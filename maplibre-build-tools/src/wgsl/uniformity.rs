//! Refuses derivatives that some pixels of a block may skip.
//!
//! A derivative compares neighbouring pixels, so WGSL allows it only where all of them take the
//! same branches. Browsers enforce this; naga does not. The rules here are those of the WGSL
//! uniformity analysis, made simpler by refusing more: a variable that differed between pixels
//! once counts as different from then on, and so does every value this file does not know.

use std::{collections::HashSet, ops::BitOr};

use naga::{
    diagnostic_filter::{
        FilterableTriggeringRule as Rule, Severity,
        StandardFilterableTriggeringRule as StandardRule,
    },
    AddressSpace, Block, Expression as E, Function, Handle, ImageQuery, LocalVariable, Module,
    Statement as S, StorageAccess, TypeInner,
};

/// A derivative, or a texture sample that needs one, which some pixels may skip.
#[derive(Debug, thiserror::Error)]
#[error(
    "the build cannot show that all pixels reach `{operation}` in {function}, and browsers refuse \
     shaders where some skip it; move it out of the branch, loop or early return that depends on \
     the pixel (the comment on `check_derivatives` lists the false alarms)"
)]
pub struct NonUniformDerivative {
    /// The function that uses the operation, after the functions that lead to it.
    pub function: String,
    /// The line of the shader from the operation on, or the first 80 characters of that.
    pub operation: String,
}

/// Checks that all pixels reach every derivative and every texture sample without a given level,
/// in a module that was parsed from `source`.
///
/// It gives a false alarm after a branch that all pixels take alike, if the branch depends on a
/// texture value, a variable passed by pointer, or a variable that differed between pixels before.
/// `@diagnostic(off, derivative_uniformity)` on a function switches the check off in it, as it
/// does in browsers.
pub fn check_derivatives(module: &Module, source: &str) -> Result<(), NonUniformDerivative> {
    let entries = module.entry_points.iter().map(|entry| &entry.function);
    let mut expressions = entries
        .chain(module.functions.iter().map(|(_, function)| function))
        .flat_map(|function| function.expressions.iter());
    if !expressions.any(|(_, expression)| needs_neighbours(expression)) {
        return Ok(());
    }
    for entry in &module.entry_points {
        result_varies(
            module,
            source,
            &entry.name,
            &entry.function,
            |_| true,
            false,
        )?;
    }
    for (_, function) in module.functions.iter() {
        result_varies(module, source, name(function), function, |_| false, false)?;
    }
    Ok(())
}

fn name(function: &Function) -> &str {
    function.name.as_deref().unwrap_or("a function")
}

/// Whether a function may return different values to different pixels, when the arguments that
/// `argument_varies` names differ and, with `varying`, only some pixels call it.
fn result_varies(
    module: &Module,
    source: &str,
    name: &str,
    function: &Function,
    argument_varies: impl Fn(usize) -> bool,
    varying: bool,
) -> Result<bool, NonUniformDerivative> {
    let arguments = function.arguments.iter().enumerate();
    let mut walk = Walk {
        module,
        source,
        name,
        function,
        // What a pointer leads to may change during the call, so it counts as different.
        varying_arguments: arguments
            .filter(|(index, argument)| {
                argument_varies(*index)
                    || matches!(module.types[argument.ty].inner, TypeInner::Pointer { .. })
            })
            .map(|(index, _)| index)
            .collect(),
        varying_variables: HashSet::new(),
        uniform_values: HashSet::new(),
        result_varies: false,
    };
    walk.block(&function.body, varying)?;
    Ok(walk.result_varies)
}

/// Ways out of a block that some pixels take and others do not.
#[derive(Clone, Copy, Default)]
struct Exits {
    returns: bool,
    breaks: bool,
    continues: bool,
}

impl Exits {
    fn any(self) -> bool {
        self.returns || self.breaks || self.continues
    }
}

impl BitOr for Exits {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self {
            returns: self.returns || other.returns,
            breaks: self.breaks || other.breaks,
            continues: self.continues || other.continues,
        }
    }
}

/// One function, called in one way and followed from its first statement to its last. In the
/// methods `varying` says that only some pixels may reach the code in question.
struct Walk<'a> {
    module: &'a Module,
    source: &'a str,
    name: &'a str,
    function: &'a Function,
    varying_arguments: HashSet<usize>,
    varying_variables: HashSet<Handle<LocalVariable>>,
    /// Computed values that are the same for all pixels that compute them.
    uniform_values: HashSet<Handle<E>>,
    result_varies: bool,
}

impl Walk<'_> {
    fn block(&mut self, block: &Block, varying: bool) -> Result<Exits, NonUniformDerivative> {
        let mut exits = Exits::default();
        for statement in block {
            exits = exits | self.statement(statement, varying || exits.any())?;
        }
        Ok(exits)
    }

    fn statement(&mut self, statement: &S, varying: bool) -> Result<Exits, NonUniformDerivative> {
        let mut exits = Exits::default();
        match statement {
            S::Emit(range) => {
                for value in range.clone() {
                    self.compute(value, varying)?;
                }
            }
            S::Block(block) => exits = self.block(block, varying)?,
            S::If {
                condition,
                accept,
                reject,
            } => {
                let varying = varying || self.varies(*condition);
                exits = self.block(accept, varying)? | self.block(reject, varying)?;
            }
            S::Switch { selector, cases } => {
                let varying = varying || self.varies(*selector);
                for case in cases {
                    exits = exits | self.block(&case.body, varying)?;
                }
                // Pixels that broke out of the switch are back now, but where a case can also
                // return or continue a loop, WGSL goes on as if they were not.
                exits.breaks &= cases.iter().any(|case| leaves_switch(&case.body, false));
            }
            S::Loop {
                body,
                continuing,
                break_if,
            } => exits = self.repeat(body, continuing, *break_if, varying)?,
            S::Break => exits.breaks = varying,
            S::Continue => exits.continues = varying,
            S::Return { value } => {
                exits.returns = varying;
                self.result_varies |= varying || value.is_some_and(|value| self.varies(value));
            }
            S::Store { pointer, value } => {
                if varying || self.varies(*pointer) || self.varies(*value) {
                    self.varying_variables.extend(self.variable(*pointer));
                }
            }
            S::Call {
                function,
                arguments,
                result,
            } => self.call(*function, arguments, *result, varying)?,
            // A discarded pixel goes on as a helper for its neighbours, so `Kill` is no way out.
            // Results of the other statements are not in `uniform_values`.
            _ => {}
        }
        Ok(exits)
    }

    fn repeat(
        &mut self,
        body: &Block,
        continuing: &Block,
        break_if: Option<Handle<E>>,
        varying: bool,
    ) -> Result<Exits, NonUniformDerivative> {
        let known = self.varying_variables.len();
        let mut exits = self.block(body, varying)? | self.block(continuing, varying)?;
        exits.breaks |= break_if.is_some_and(|condition| self.varies(condition));
        // The next round starts with the variables of this one, and without the pixels that left.
        let next_varying = varying || exits.any();
        if next_varying != varying || self.varying_variables.len() > known {
            return self.repeat(body, continuing, break_if, next_varying);
        }
        Ok(Exits {
            returns: exits.returns,
            ..Exits::default()
        })
    }

    fn call(
        &mut self,
        function: Handle<Function>,
        arguments: &[Handle<E>],
        result: Option<Handle<E>>,
        varying: bool,
    ) -> Result<(), NonUniformDerivative> {
        for argument in arguments {
            self.varying_variables.extend(self.variable(*argument));
        }
        let callee = &self.module.functions[function];
        let argument_varies = |index| {
            arguments
                .get(index)
                .is_none_or(|argument| self.varies(*argument))
        };
        let varies = result_varies(
            self.module,
            self.source,
            name(callee),
            callee,
            argument_varies,
            varying,
        )
        .map_err(|error| NonUniformDerivative {
            function: format!("{} -> {}", self.name, error.function),
            ..error
        })?;
        if let Some(result) = result {
            self.set_uniform(result, !varies);
        }
        Ok(())
    }

    fn compute(&mut self, value: Handle<E>, varying: bool) -> Result<(), NonUniformDerivative> {
        let expression = &self.function.expressions[value];
        if varying && needs_neighbours(expression) && !self.is_switched_off() {
            let span = self.function.expressions.get_span(value).to_range();
            let code = span.and_then(|range| self.source.get(range.start..)?.lines().next());
            let code = code.unwrap_or("a derivative").trim_end();
            return Err(NonUniformDerivative {
                function: self.name.to_owned(),
                operation: code.chars().take(80).collect(),
            });
        }
        self.set_uniform(value, self.has_uniform_operands(expression));
        Ok(())
    }

    /// Whether the shader has a `diagnostic` filter that turns this rule off for the function.
    fn is_switched_off(&self) -> bool {
        let mut next = self.function.diagnostic_filter_leaf;
        while let Some(filter) = next {
            let filter = &self.module.diagnostic_filters[filter];
            if filter.inner.triggering_rule == Rule::Standard(StandardRule::DerivativeUniformity) {
                return filter.inner.new_severity != Severity::Error;
            }
            next = filter.parent;
        }
        false
    }

    fn set_uniform(&mut self, value: Handle<E>, uniform: bool) {
        if uniform {
            self.uniform_values.insert(value);
        } else {
            self.uniform_values.remove(&value);
        }
    }

    /// The local variable that a pointer leads into.
    fn variable(&self, mut pointer: Handle<E>) -> Option<Handle<LocalVariable>> {
        loop {
            match self.function.expressions[pointer] {
                E::Access { base, .. } | E::AccessIndex { base, .. } => pointer = base,
                E::LocalVariable(variable) => return Some(variable),
                _ => return None,
            }
        }
    }

    /// Whether a value may differ between pixels. A pointer to a global variable answers for what
    /// the variable holds, and one to a local variable only for which part of it is meant.
    fn varies(&self, value: Handle<E>) -> bool {
        match self.function.expressions[value] {
            E::Literal(_)
            | E::Constant(_)
            | E::Override(_)
            | E::ZeroValue(_)
            | E::LocalVariable(_) => false,
            E::FunctionArgument(index) => {
                usize::try_from(index).map_or(true, |index| self.varying_arguments.contains(&index))
            }
            E::GlobalVariable(variable) => match self.module.global_variables[variable].space {
                AddressSpace::Uniform | AddressSpace::Handle => false,
                AddressSpace::Storage { access } => access.contains(StorageAccess::STORE),
                _ => true,
            },
            _ => !self.uniform_values.contains(&value),
        }
    }

    /// Whether an expression computes the same for all pixels because its operands are the same.
    fn has_uniform_operands(&self, expression: &E) -> bool {
        let same = |value: &Handle<E>| !self.varies(*value);
        match expression {
            E::AccessIndex { base: value, .. }
            | E::Splat { value, .. }
            | E::Swizzle { vector: value, .. }
            | E::Unary { expr: value, .. }
            | E::Relational {
                argument: value, ..
            }
            | E::As { expr: value, .. }
            | E::ArrayLength(value) => same(value),
            E::Load { pointer } => {
                let variable = self.variable(*pointer);
                same(pointer) && !variable.is_some_and(|v| self.varying_variables.contains(&v))
            }
            E::Access {
                base: left,
                index: right,
            }
            | E::Binary { left, right, .. } => same(left) && same(right),
            E::Select {
                condition,
                accept,
                reject,
            } => same(condition) && same(accept) && same(reject),
            E::Compose { components, .. } => components.iter().all(same),
            E::Math {
                arg,
                arg1,
                arg2,
                arg3,
                ..
            } => same(arg) && [arg1, arg2, arg3].into_iter().flatten().all(same),
            E::ImageQuery { image, query } => {
                same(image)
                    && !matches!(query, ImageQuery::Size { level: Some(level) } if !same(level))
            }
            _ => false,
        }
    }
}

/// Whether an operation compares neighbouring pixels.
fn needs_neighbours(expression: &E) -> bool {
    match expression {
        E::Derivative { .. } => true,
        E::ImageSample { level, .. } => level.implicit_derivatives(),
        _ => false,
    }
}

/// Whether a case of a switch may return, or continue a loop around the switch.
fn leaves_switch(block: &Block, in_inner_loop: bool) -> bool {
    block.iter().any(|statement| match statement {
        S::Return { .. } => true,
        S::Continue => !in_inner_loop,
        S::Block(block) => leaves_switch(block, in_inner_loop),
        S::If { accept, reject, .. } => [accept, reject]
            .into_iter()
            .any(|block| leaves_switch(block, in_inner_loop)),
        S::Switch { cases, .. } => cases
            .iter()
            .any(|case| leaves_switch(&case.body, in_inner_loop)),
        S::Loop { body, .. } => leaves_switch(body, true),
        _ => false,
    })
}

#[cfg(test)]
mod tests;
