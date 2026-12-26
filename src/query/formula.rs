//! Arithmetic over series keys: `a / b * 100`, `(a - b) / a`.

use anyhow::{bail, Result};

#[derive(Debug, Clone)]
pub enum F {
    Num(f64),
    Var(String),
    Neg(Box<F>),
    Bin(Box<F>, char, Box<F>),
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn expr(&mut self) -> Result<F> {
        let mut l = self.term()?;
        loop {
            self.ws();
            match self.s.get(self.i) {
                Some(&c) if c == b'+' || c == b'-' => {
                    self.i += 1;
                    l = F::Bin(Box::new(l), c as char, Box::new(self.term()?));
                }
                _ => return Ok(l),
            }
        }
    }
    fn term(&mut self) -> Result<F> {
        let mut l = self.atom()?;
        loop {
            self.ws();
            match self.s.get(self.i) {
                Some(&c) if c == b'*' || c == b'/' => {
                    self.i += 1;
                    l = F::Bin(Box::new(l), c as char, Box::new(self.atom()?));
                }
                _ => return Ok(l),
            }
        }
    }
    fn atom(&mut self) -> Result<F> {
        self.ws();
        match self.s.get(self.i) {
            Some(b'(') => {
                self.i += 1;
                let e = self.expr()?;
                self.ws();
                if self.s.get(self.i) != Some(&b')') {
                    bail!("missing ) in formula");
                }
                self.i += 1;
                Ok(e)
            }
            Some(b'-') => {
                self.i += 1;
                Ok(F::Neg(Box::new(self.atom()?)))
            }
            Some(c) if c.is_ascii_digit() || *c == b'.' => {
                let st = self.i;
                while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.' || self.s[self.i] == b'e') {
                    self.i += 1;
                }
                Ok(F::Num(std::str::from_utf8(&self.s[st..self.i])?.parse()?))
            }
            Some(c) if c.is_ascii_alphabetic() || *c == b'_' => {
                let st = self.i;
                while self.i < self.s.len() && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_') {
                    self.i += 1;
                }
                Ok(F::Var(std::str::from_utf8(&self.s[st..self.i])?.to_string()))
            }
            _ => bail!("could not parse formula at position {}", self.i + 1),
        }
    }
}

pub fn parse(s: &str) -> Result<F> {
    let mut p = P { s: s.as_bytes(), i: 0 };
    let e = p.expr()?;
    p.ws();
    if p.i != p.s.len() {
        bail!("could not parse formula at position {}", p.i + 1);
    }
    Ok(e)
}

impl F {
    pub fn vars(&self, out: &mut Vec<String>) {
        match self {
            F::Var(v) => out.push(v.clone()),
            F::Neg(a) => a.vars(out),
            F::Bin(a, _, b) => {
                a.vars(out);
                b.vars(out);
            }
            F::Num(_) => {}
        }
    }
    pub fn eval(&self, get: &dyn Fn(&str) -> Option<f64>) -> Option<f64> {
        match self {
            F::Num(n) => Some(*n),
            F::Var(v) => get(v),
            F::Neg(a) => a.eval(get).map(|x| -x),
            F::Bin(a, op, b) => {
                let (x, y) = (a.eval(get)?, b.eval(get)?);
                let r = match op {
                    '+' => x + y,
                    '-' => x - y,
                    '*' => x * y,
                    _ => {
                        if y == 0.0 {
                            return None;
                        }
                        x / y
                    }
                };
                r.is_finite().then_some(r)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn works() {
        let f = parse("(a - b) / a * 100").unwrap();
        let get = |k: &str| match k {
            "a" => Some(200.0),
            "b" => Some(50.0),
            _ => None,
        };
        assert_eq!(f.eval(&get), Some(75.0));
        assert_eq!(parse("a / c").unwrap().eval(&get), None);
        assert_eq!(parse("a / 0").unwrap().eval(&get), None);
        assert_eq!(parse("-a + 2.5e1").unwrap().eval(&get), Some(-175.0));
        assert!(parse("a +").is_err());
    }
}
