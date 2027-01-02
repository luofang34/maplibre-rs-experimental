//! What the next request for a tile is for, and which sources it asks.

/// What the next request for a tile is for, so that it can leave the tile's other sources as
/// they are.
#[derive(Clone, Debug, Default)]
pub(super) enum Scope {
    /// Nothing changed since the last request was made.
    #[default]
    Nothing,
    /// The data of these sources changed, or their pauses ran out. Sorted, each once.
    Sources(Vec<String>),
    /// Anything about the tile may have changed.
    Everything,
}

impl Scope {
    /// Adds `sources`, or everything (`None`), which outranks any sources, whichever comes first.
    pub(super) fn add(&mut self, sources: Option<&[String]>) {
        let (Some(sources), false) = (sources, matches!(self, Self::Everything)) else {
            *self = Self::Everything;
            return;
        };
        let mut scope = match std::mem::take(self) {
            Self::Sources(scope) => scope,
            Self::Nothing | Self::Everything => Vec::new(),
        };
        scope.extend_from_slice(sources);
        scope.sort_unstable();
        scope.dedup();
        *self = Self::Sources(scope);
    }

    /// Adds what `other` is for.
    pub(super) fn unite(&mut self, other: Self) {
        match other {
            Self::Nothing => {}
            Self::Everything => *self = Self::Everything,
            Self::Sources(sources) => {
                self.add(Some(&sources));
            }
        }
    }

    /// Whether a request for `asked`, or for every source, covers all of it.
    pub(super) fn is_within(&self, asked: Option<&[String]>) -> bool {
        match (self, asked) {
            (Self::Nothing, _) | (_, None) => true,
            (Self::Everything, Some(_)) => false,
            (Self::Sources(scope), Some(asked)) => {
                scope.iter().all(|source| asked.contains(source))
            }
        }
    }
}

/// What a request for a tile is to ask for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Every source of the tile.
    Every,
    /// These sources, at least one.
    Only(Vec<String>),
    /// No source: all that the request would be for wait out their pauses.
    Nothing,
}
