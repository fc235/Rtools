//! Expression calculator: + - * / % ^, parentheses, unary minus.

/// Tokens after which the calculator expects an operand.
pub const OPERATORS: &[char] = &['+', '-', '*', '/', '×', '÷', '%', '^', '('];

/// Distinguish arithmetic (including unfinished input) from app names like 7-Zip.
pub fn looks_like_expression(s: &str) -> bool {
    s.contains(OPERATORS)
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars().all(|c| {
            c.is_ascii_digit()
                || c.is_whitespace()
                || matches!(c, '.' | ')')
                || OPERATORS.contains(&c)
        })
}

pub fn eval(input: &str) -> Option<f64> {
    let s = input.trim();
    // Bound recursion for deeply nested input pasted into the search bar.
    if s.len() > 2048
        || !looks_like_expression(s)
        || s.chars().filter(|&c| "+-^(".contains(c)).count() > 128
    {
        return None;
    }
    let mut p = Parser {
        chars: s.chars().filter(|c| !c.is_whitespace()).collect(),
        pos: 0,
    };
    let v = p.expr()?;
    (p.pos == p.chars.len() && v.is_finite()).then_some(v)
}

pub fn format(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    // The displayed number becomes the next operand. Only round away floating-point
    // noise (0.1 + 0.2); preserve the precision of fractions and tiny results.
    if v.fract() != 0.0 {
        let rounded = (v * 1e10).round() / 1e10;
        if (v - rounded).abs() <= 2.0 * f64::EPSILON * v.abs() {
            return rounded.to_string();
        }
    }
    v.to_string()
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(c @ ('+' | '-')) = self.peek() {
            self.pos += 1;
            let r = self.term()?;
            v = if c == '+' { v + r } else { v - r };
        }
        Some(v)
    }

    fn term(&mut self) -> Option<f64> {
        let mut v = self.factor()?;
        while let Some(c @ ('*' | '/' | '%' | '×' | '÷')) = self.peek() {
            self.pos += 1;
            let r = self.factor()?;
            v = match c {
                '*' | '×' => v * r,
                '/' | '÷' => v / r,
                _ => v % r,
            };
        }
        Some(v)
    }

    fn factor(&mut self) -> Option<f64> {
        let base = match self.peek()? {
            sign @ ('-' | '+') => {
                self.pos += 1;
                let value = self.factor()?;
                return Some(if sign == '-' { -value } else { value });
            }
            '(' => {
                self.pos += 1;
                let v = self.expr()?;
                (self.peek() == Some(')')).then(|| self.pos += 1)?;
                v
            }
            _ => self.number()?,
        };
        if self.peek() == Some('^') {
            self.pos += 1;
            return Some(base.powf(self.factor()?)); // right associative
        }
        Some(base)
    }

    fn number(&mut self) -> Option<f64> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == '.') {
            self.pos += 1;
        }
        self.chars[start..self.pos]
            .iter()
            .collect::<String>()
            .parse()
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_expressions() {
        assert_eq!(eval("1+2*3"), Some(7.0));
        assert_eq!(eval("(1+2)*3"), Some(9.0));
        assert_eq!(eval("2^3^2"), Some(512.0));
        assert_eq!(eval("-3 + 10 % 4"), Some(-1.0));
        assert_eq!(eval("1/4"), Some(0.25));
        assert_eq!(eval("6×4÷2"), Some(12.0));
        assert!(eval(&"(".repeat(20000)).is_none());
    }

    #[test]
    fn powers_bind_before_leading_signs() {
        assert_eq!(eval("(-2)^2"), Some(4.0));
        assert_eq!(eval("2^-2"), Some(0.25));
        assert_eq!(eval("-2^2"), Some(-4.0));
    }

    #[test]
    fn rejects_non_expressions() {
        assert_eq!(eval("chrome"), None);
        assert_eq!(eval("42"), None);
        assert_eq!(eval("1+"), None);
        assert_eq!(eval("1/0"), None);
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(format(7.0), "7");
        assert_eq!(format(0.1 + 0.2), "0.3");
    }

    #[test]
    fn formatted_answers_can_be_used_in_the_next_expression() {
        for (first, suffix) in [
            ("1/3", "*3"),
            ("1/10^12", "*10^12"),
            ("-1/10^12", "*-10^12"),
        ] {
            let answer = format(eval(first).unwrap());
            let next = format!("{answer}{suffix}");
            assert_eq!(format(eval(&next).unwrap()), "1", "{next}");
        }
        assert_eq!(format(-0.0), "0");
    }
}
