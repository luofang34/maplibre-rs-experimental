//! Panic-free SVG path data (`d="..."`) and numeric list parser.

use super::parse::{svg_err, SvgError};

const MAX_PATH_CMDS: usize = 16384;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PathCmd {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Arc {
        rx: f32,
        ry: f32,
        x_rot_deg: f32,
        large_arc: bool,
        sweep: bool,
        x: f32,
        y: f32,
    },
    Close,
}

pub(super) struct NumCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> NumCursor<'a> {
    pub(super) fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_sep(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn next_cmd(&mut self) -> Option<char> {
        self.skip_sep();
        let &b = self.bytes.get(self.pos)?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(char::from(b))
        } else {
            None
        }
    }

    fn at_end(&mut self) -> bool {
        self.skip_sep();
        self.pos >= self.bytes.len()
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip_sep();
        match self.bytes.get(self.pos)? {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }

    pub(super) fn num(&mut self) -> Option<f32> {
        self.skip_sep();
        let start = self.pos;
        if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let (mut dot, mut exp, mut digits) = (false, false, false);
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_digit() {
                digits = true;
                self.pos += 1;
            } else if b == b'.' && !dot && !exp {
                dot = true;
                self.pos += 1;
            } else if (b == b'e' || b == b'E') && digits && !exp {
                exp = true;
                self.pos += 1;
                if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(self.bytes.get(start..self.pos)?).ok()?;
        let v = s.parse::<f32>().ok()?;
        v.is_finite().then_some(v)
    }

    pub(super) fn all_nums(&mut self) -> Vec<f32> {
        let mut out = Vec::new();
        while let Some(v) = self.num() {
            out.push(v);
        }
        out
    }
}

struct PathState {
    cx: f32,
    cy: f32,
    sx: f32,
    sy: f32,
    last_c: Option<(f32, f32)>,
    last_q: Option<(f32, f32)>,
    active: Option<char>,
    cmds: Vec<PathCmd>,
}

impl PathState {
    fn new() -> Self {
        Self {
            cx: 0.0,
            cy: 0.0,
            sx: 0.0,
            sy: 0.0,
            last_c: None,
            last_q: None,
            active: None,
            cmds: Vec::new(),
        }
    }

    fn step(&mut self, cur: &mut NumCursor<'_>, cmd: char) -> Result<(), SvgError> {
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (self.cx, self.cy) } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            'Z' => {
                self.cmds.push(PathCmd::Close);
                (self.cx, self.cy) = (self.sx, self.sy);
                (self.last_c, self.last_q, self.active) = (None, None, None);
            }
            'M' => {
                let (Some(x), Some(y)) = (cur.num(), cur.num()) else {
                    return Err(svg_err("bad M command"));
                };
                (self.cx, self.cy) = (x + ox, y + oy);
                (self.sx, self.sy) = (self.cx, self.cy);
                self.cmds.push(PathCmd::Move(self.cx, self.cy));
                (self.last_c, self.last_q) = (None, None);
                self.active = Some(if rel { 'l' } else { 'L' });
            }
            'L' => {
                let (Some(x), Some(y)) = (cur.num(), cur.num()) else {
                    return Err(svg_err("bad L command"));
                };
                (self.cx, self.cy) = (x + ox, y + oy);
                self.cmds.push(PathCmd::Line(self.cx, self.cy));
                (self.last_c, self.last_q) = (None, None);
            }
            'H' => {
                let Some(x) = cur.num() else {
                    return Err(svg_err("bad H command"));
                };
                self.cx = x + ox;
                self.cmds.push(PathCmd::Line(self.cx, self.cy));
                (self.last_c, self.last_q) = (None, None);
            }
            'V' => {
                let Some(y) = cur.num() else {
                    return Err(svg_err("bad V command"));
                };
                self.cy = y + oy;
                self.cmds.push(PathCmd::Line(self.cx, self.cy));
                (self.last_c, self.last_q) = (None, None);
            }
            'C' | 'S' | 'Q' | 'T' | 'A' => {
                self.step_curve(cur, cmd.to_ascii_uppercase(), ox, oy)?
            }
            _ => return Err(svg_err(format!("unsupported path command '{cmd}'"))),
        }
        Ok(())
    }

    fn step_curve(
        &mut self,
        cur: &mut NumCursor<'_>,
        upper: char,
        ox: f32,
        oy: f32,
    ) -> Result<(), SvgError> {
        match upper {
            'C' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    cur.num(),
                    cur.num(),
                    cur.num(),
                    cur.num(),
                    cur.num(),
                    cur.num(),
                ) else {
                    return Err(svg_err("bad C command"));
                };
                let (c2x, c2y) = (x2 + ox, y2 + oy);
                (self.cx, self.cy) = (x + ox, y + oy);
                self.cmds
                    .push(PathCmd::Cubic(x1 + ox, y1 + oy, c2x, c2y, self.cx, self.cy));
                (self.last_c, self.last_q) = (Some((c2x, c2y)), None);
            }
            'S' => {
                let (Some(x2), Some(y2), Some(x), Some(y)) =
                    (cur.num(), cur.num(), cur.num(), cur.num())
                else {
                    return Err(svg_err("bad S command"));
                };
                let (x1, y1) = self.last_c.map_or((self.cx, self.cy), |(px, py)| {
                    (2.0 * self.cx - px, 2.0 * self.cy - py)
                });
                let (c2x, c2y) = (x2 + ox, y2 + oy);
                (self.cx, self.cy) = (x + ox, y + oy);
                self.cmds
                    .push(PathCmd::Cubic(x1, y1, c2x, c2y, self.cx, self.cy));
                (self.last_c, self.last_q) = (Some((c2x, c2y)), None);
            }
            'Q' => {
                let (Some(x1), Some(y1), Some(x), Some(y)) =
                    (cur.num(), cur.num(), cur.num(), cur.num())
                else {
                    return Err(svg_err("bad Q command"));
                };
                let (qx, qy) = (x1 + ox, y1 + oy);
                (self.cx, self.cy) = (x + ox, y + oy);
                self.cmds.push(PathCmd::Quad(qx, qy, self.cx, self.cy));
                (self.last_c, self.last_q) = (None, Some((qx, qy)));
            }
            'T' => {
                let (Some(x), Some(y)) = (cur.num(), cur.num()) else {
                    return Err(svg_err("bad T command"));
                };
                let (qx, qy) = self.last_q.map_or((self.cx, self.cy), |(px, py)| {
                    (2.0 * self.cx - px, 2.0 * self.cy - py)
                });
                (self.cx, self.cy) = (x + ox, y + oy);
                self.cmds.push(PathCmd::Quad(qx, qy, self.cx, self.cy));
                (self.last_c, self.last_q) = (None, Some((qx, qy)));
            }
            'A' => self.step_arc(cur, ox, oy)?,
            _ => {}
        }
        Ok(())
    }

    fn step_arc(&mut self, cur: &mut NumCursor<'_>, ox: f32, oy: f32) -> Result<(), SvgError> {
        let (Some(rx), Some(ry), Some(rot), Some(la), Some(sw), Some(x), Some(y)) = (
            cur.num(),
            cur.num(),
            cur.num(),
            cur.flag(),
            cur.flag(),
            cur.num(),
            cur.num(),
        ) else {
            return Err(svg_err("bad A command"));
        };
        (self.cx, self.cy) = (x + ox, y + oy);
        self.cmds.push(PathCmd::Arc {
            rx: rx.abs(),
            ry: ry.abs(),
            x_rot_deg: rot,
            large_arc: la,
            sweep: sw,
            x: self.cx,
            y: self.cy,
        });
        (self.last_c, self.last_q) = (None, None);
        Ok(())
    }
}

pub(super) fn parse_path_data(d: &str) -> Result<Vec<PathCmd>, SvgError> {
    let mut cur = NumCursor::new(d);
    let mut state = PathState::new();
    while !cur.at_end() {
        if let Some(cmd) = cur.next_cmd() {
            state.active = Some(cmd);
        }
        let Some(cmd) = state.active else {
            break;
        };
        if state.cmds.len() >= MAX_PATH_CMDS {
            return Err(svg_err("path command limit exceeded"));
        }
        state.step(&mut cur, cmd)?;
    }
    Ok(state.cmds)
}
