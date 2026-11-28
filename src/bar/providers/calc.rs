//! Calculator: `=` scopes to it, and unscoped text that clearly is maths shows its result.
//!
//! Own recursive-descent parser, no eval. Supports `+ - * / ^ %`, unary minus, parentheses,
//! implicit multiplication (`2pi`, `2(3+4)`), the functions sin cos tan asin acos atan sqrt
//! abs ln log log2 exp floor ceil round min max pow, the constants pi e tau, and 0x/0b/0o
//! integers. Trig works in radians; a trailing `deg` converts a number (`sin(30deg)`).
//! Thousands separators are not supported: `,` only separates function arguments.

use serde::{Deserialize, Serialize};

use super::run::DIRECT_SCORE;
use super::{Cx, Provider};
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;

const HISTORY: usize = 20;
const STORE: &str = "calc.json";

#[derive(Default)]
pub struct Calc {
    history: Vec<Entry>,
    loaded: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Entry {
    expr: String,
    result: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct History {
    items: Vec<Entry>,
}

impl Calc {
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let h: History = crate::store::load(STORE);
        self.history = h.items.into_iter().filter(|e| eval(&e.expr).is_ok()).take(HISTORY).collect();
    }

    fn remember(&mut self, expr: &str, result: &str) {
        self.history.retain(|e| e.expr != expr);
        self.history.insert(0, Entry { expr: expr.to_string(), result: result.to_string() });
        self.history.truncate(HISTORY);
        crate::store::save(STORE, &History { items: self.history.clone() });
    }
}

impl Provider for Calc {
    fn id(&self) -> &'static str {
        "calc"
    }

    fn name(&self) -> &'static str {
        "Calculator"
    }

    fn icon(&self) -> &'static str {
        "calculate"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("=")
    }

    fn query(&mut self, q: &Query, _cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope.is_some();
        if !scoped && !looks_like_maths(&q.text) {
            return;
        }
        match eval(&q.text).ok().and_then(|v| format_number(v).map(|r| (v, r))) {
            Some((v, r)) => out.push(result_item(&q.text, v, &r, if scoped { DIRECT_SCORE } else { DIRECT_SCORE - 1 })),
            None if scoped => out.push(invalid(q)),
            None => {}
        }
    }

    fn home(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope.is_none() {
            return;
        }
        self.load();
        out.extend(self.history.iter().take(limit).enumerate().map(|(i, e)| {
            Item::new(format!("calc:history:{i}"), e.result.clone(), format!("= {}", e.expr), Icon::sym("history"), copy_action(&e.expr))
                .score(1_000 - i as i32)
        }));
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        let Some(expr) = op.strip_prefix("copy:") else { return Done::Close };
        if let Some(r) = eval(expr).ok().and_then(format_number) {
            self.load();
            crate::widgets::ui::copy_text(&r);
            self.remember(expr, &r);
        }
        Done::Close
    }
}

fn copy_action(expr: &str) -> Action {
    Action::call("calc", &format!("copy:{expr}"))
}

fn invalid(q: &Query) -> Item {
    Item::new("calc:invalid", "Not a valid expression", q.text.clone(), Icon::sym("error"), Action::SetQuery(q.raw.clone())).score(DIRECT_SCORE)
}

fn result_item(expr: &str, v: f64, result: &str, score: i32) -> Item {
    let mut item = Item::new("calc:result", result, format!("= {expr}"), Icon::sym("calculate"), copy_action(expr))
        .score(score)
        .more("Copy expression = result", Some("Ctrl+Shift+C"), Action::Copy(format!("{expr} = {result}")))
        .more("Paste result", Some("Ctrl+Enter"), Action::Paste(result.to_string()));
    if let Some((hex, bin)) = radix_forms(v) {
        item = item.more("Copy as hex", None, Action::Copy(hex)).more("Copy as binary", None, Action::Copy(bin));
    }
    item
}

/// Hex and binary text of an integer result, None for fractions and huge values.
fn radix_forms(v: f64) -> Option<(String, String)> {
    if v.fract() != 0.0 || v.abs() >= 9_007_199_254_740_992.0 {
        return None;
    }
    let (sign, n) = if v < 0.0 { ("-", (-v) as u64) } else { ("", v as u64) };
    Some((format!("{sign}0x{n:X}"), format!("{sign}0b{n:b}")))
}

/// Unscoped text counts as maths when it has a digit, an operator or a known word, and parses
/// to a finite number (and is not an ISO date).
fn looks_like_maths(t: &str) -> bool {
    let has_digit = t.chars().any(|c| c.is_ascii_digit());
    let has_op = t.chars().any(|c| "+-*/^%(×÷".contains(c))
        || t.split(|c: char| !c.is_alphanumeric()).map(|w| w.trim_start_matches(|c: char| c.is_ascii_digit())).any(|w| FUNCS.contains(&w) || CONSTS.iter().any(|(n, _)| *n == w));
    has_digit && has_op && !is_iso_date(t) && matches!(eval(t), Ok(v) if format_number(v).is_some())
}

fn is_iso_date(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 10 && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() })
}

/// Up to 12 significant digits, trailing zeros trimmed, no "-0"; None for inf and NaN.
fn format_number(v: f64) -> Option<String> {
    if !v.is_finite() {
        return None;
    }
    if v == 0.0 {
        return Some("0".into());
    }
    let sci = format!("{:.11e}", v.abs());
    let (mant, exp) = sci.split_once('e')?;
    let exp: i32 = exp.parse().ok()?;
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let n = digits.len() as i32;
    let body = if (-7..21).contains(&exp) {
        if exp < 0 {
            format!("0.{}{digits}", "0".repeat((-exp - 1) as usize))
        } else if n <= exp + 1 {
            format!("{digits}{}", "0".repeat((exp + 1 - n) as usize))
        } else {
            format!("{}.{}", &digits[..(exp + 1) as usize], &digits[(exp + 1) as usize..])
        }
    } else if n == 1 {
        format!("{digits}e{exp}")
    } else {
        format!("{}.{}e{exp}", &digits[..1], &digits[1..])
    };
    Some(if v < 0.0 { format!("-{body}") } else { body })
}

const FUNCS: [&str; 18] = [
    "sin", "cos", "tan", "asin", "acos", "atan", "sqrt", "abs", "ln", "log", "log2", "exp", "floor", "ceil", "round", "min", "max", "pow",
];
const CONSTS: [(&str, f64); 3] = [("pi", std::f64::consts::PI), ("e", std::f64::consts::E), ("tau", std::f64::consts::TAU)];

/// Evaluates an expression. The error is a short reason (not shown to the user).
fn eval(text: &str) -> Result<f64, &'static str> {
    // The parser recurses per operator and bracket; long input is not maths anyone types.
    if text.chars().count() > MAX_EXPR {
        return Err("too long");
    }
    let mut p = Parser { s: text.chars().collect(), i: 0 };
    let v = p.expr()?;
    if p.peek().is_some() {
        return Err("unexpected text");
    }
    Ok(v)
}

const MAX_EXPR: usize = 200;

struct Parser {
    s: Vec<char>,
    i: usize,
}

impl Parser {
    fn peek(&mut self) -> Option<char> {
        while self.s.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        if hit {
            self.i += 1;
        }
        hit
    }

    fn expr(&mut self) -> Result<f64, &'static str> {
        let mut v = self.term()?;
        loop {
            if self.eat('+') {
                v += self.term()?;
            } else if self.eat('-') {
                v -= self.term()?;
            } else {
                return Ok(v);
            }
        }
    }

    fn term(&mut self) -> Result<f64, &'static str> {
        let mut v = self.unary()?;
        loop {
            match self.peek() {
                Some('*') | Some('×') => {
                    self.i += 1;
                    v *= self.unary()?;
                }
                Some('/') | Some('÷') => {
                    self.i += 1;
                    v /= self.unary()?;
                }
                Some('%') => {
                    self.i += 1;
                    v %= self.unary()?;
                }
                // Implicit multiplication: "2pi", "2(3+4)", "(1+2)(3+4)", "(2)3".
                Some(c) if c == '(' || c.is_alphabetic() => v *= self.power()?,
                Some(c) if c.is_ascii_digit() && self.i > 0 && self.s[self.i - 1] == ')' => v *= self.power()?,
                _ => return Ok(v),
            }
        }
    }

    fn unary(&mut self) -> Result<f64, &'static str> {
        if self.eat('-') {
            Ok(-self.unary()?)
        } else if self.eat('+') {
            self.unary()
        } else {
            self.power()
        }
    }

    /// `^` is right-associative and binds tighter than unary minus: -2^2 = -4, 2^-1 = 0.5.
    fn power(&mut self) -> Result<f64, &'static str> {
        let base = self.postfix()?;
        if self.eat('^') {
            Ok(base.powf(self.unary()?))
        } else {
            Ok(base)
        }
    }

    /// A primary followed by an optional `deg` suffix.
    fn postfix(&mut self) -> Result<f64, &'static str> {
        let v = self.primary()?;
        let save = self.i;
        if self.peek().is_some_and(|c| c.is_alphabetic()) && self.word() == "deg" {
            return Ok(v.to_radians());
        }
        self.i = save;
        Ok(v)
    }

    fn word(&mut self) -> String {
        self.peek();
        let start = self.i;
        while self.s.get(self.i).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
            self.i += 1;
        }
        self.s[start..self.i].iter().collect::<String>().to_lowercase()
    }

    fn primary(&mut self) -> Result<f64, &'static str> {
        match self.peek() {
            Some('(') => {
                self.i += 1;
                let v = self.expr()?;
                if !self.eat(')') {
                    return Err("missing )");
                }
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() || c == '.' => self.number(),
            Some(c) if c.is_alphabetic() => self.name(),
            _ => Err("expected a value"),
        }
    }

    fn name(&mut self) -> Result<f64, &'static str> {
        let w = self.word();
        if let Some((_, v)) = CONSTS.iter().find(|(n, _)| *n == w) {
            return Ok(*v);
        }
        if !FUNCS.contains(&w.as_str()) {
            return Err("unknown name");
        }
        if !self.eat('(') {
            return Err("function needs (");
        }
        let mut args = vec![self.expr()?];
        while self.eat(',') {
            args.push(self.expr()?);
        }
        if !self.eat(')') {
            return Err("missing )");
        }
        call(&w, &args)
    }

    fn number(&mut self) -> Result<f64, &'static str> {
        if self.s.get(self.i) == Some(&'0') {
            let radix = match self.s.get(self.i + 1).map(|c| c.to_ascii_lowercase()) {
                Some('x') => 16,
                Some('b') => 2,
                Some('o') => 8,
                _ => 0,
            };
            if radix != 0 {
                return self.radix(radix);
            }
        }
        let start = self.i;
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == '.' || *c == '_') {
            self.i += 1;
        }
        // An exponent only when digits follow ("2e3"); otherwise "2e" is 2 times e.
        if matches!(self.s.get(self.i), Some('e') | Some('E')) {
            let mut j = self.i + 1;
            if matches!(self.s.get(j), Some('+') | Some('-')) {
                j += 1;
            }
            if self.s.get(j).is_some_and(|c| c.is_ascii_digit()) {
                while self.s.get(j).is_some_and(|c| c.is_ascii_digit()) {
                    j += 1;
                }
                self.i = j;
            }
        }
        let t: String = self.s[start..self.i].iter().filter(|c| **c != '_').collect();
        t.parse::<f64>().map_err(|_| "bad number")
    }

    fn radix(&mut self, radix: u32) -> Result<f64, &'static str> {
        self.i += 2;
        let start = self.i;
        while self.s.get(self.i).is_some_and(|c| c.is_digit(radix) || *c == '_') {
            self.i += 1;
        }
        let t: String = self.s[start..self.i].iter().filter(|c| **c != '_').collect();
        u64::from_str_radix(&t, radix).map(|n| n as f64).map_err(|_| "bad number")
    }
}

fn call(name: &str, a: &[f64]) -> Result<f64, &'static str> {
    let one = |f: fn(f64) -> f64| if let [x] = a { Ok(f(*x)) } else { Err("wrong argument count") };
    let two = |f: fn(f64, f64) -> f64| if let [x, y] = a { Ok(f(*x, *y)) } else { Err("wrong argument count") };
    match name {
        "sin" => one(f64::sin),
        "cos" => one(f64::cos),
        "tan" => one(f64::tan),
        "asin" => one(f64::asin),
        "acos" => one(f64::acos),
        "atan" => one(f64::atan),
        "sqrt" => one(f64::sqrt),
        "abs" => one(f64::abs),
        "ln" => one(f64::ln),
        "log" => one(f64::log10),
        "log2" => one(f64::log2),
        "exp" => one(f64::exp),
        "floor" => one(f64::floor),
        "ceil" => one(f64::ceil),
        "round" => one(f64::round),
        "min" => two(f64::min),
        "max" => two(f64::max),
        "pow" => two(f64::powf),
        _ => Err("unknown function"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(t: &str) -> f64 {
        eval(t).unwrap_or_else(|e| panic!("{t}: {e}"))
    }

    fn close(t: &str, want: f64) {
        let v = ev(t);
        assert!((v - want).abs() < 1e-9, "{t} = {v}, want {want}");
    }

    fn shown(t: &str) -> String {
        format_number(ev(t)).unwrap_or_else(|| "none".into())
    }

    #[test]
    fn precedence_and_associativity() {
        assert_eq!(ev("2+3*4"), 14.0);
        assert_eq!(ev("(2+3)*4"), 20.0);
        assert_eq!(ev("2^3^2"), 512.0);
        assert_eq!(ev("10-4-3"), 3.0);
        assert_eq!(ev("100/10/5"), 2.0);
        assert_eq!(ev("7%4"), 3.0);
        assert_eq!(ev("2*3%4"), 2.0);
    }

    #[test]
    fn unary_minus() {
        assert_eq!(ev("-2^2"), -4.0);
        assert_eq!(ev("2^-1"), 0.5);
        assert_eq!(ev("--3"), 3.0);
        assert_eq!(ev("4*-2"), -8.0);
        assert_eq!(ev("-(1+2)"), -3.0);
        assert_eq!(ev("+5"), 5.0);
    }

    #[test]
    fn implicit_multiplication() {
        close("2pi", 2.0 * std::f64::consts::PI);
        assert_eq!(ev("2(3+4)"), 14.0);
        assert_eq!(ev("(1+2)(3+4)"), 21.0);
        assert_eq!(ev("(2)3"), 6.0);
        close("2e", 2.0 * std::f64::consts::E);
        assert_eq!(ev("2e3"), 2000.0);
        assert_eq!(ev("1.5e-1"), 0.15);
    }

    #[test]
    fn functions_and_constants() {
        assert_eq!(ev("sqrt(16)"), 4.0);
        assert_eq!(ev("abs(-3)"), 3.0);
        assert_eq!(ev("log(1000)"), 3.0);
        assert_eq!(ev("log2(8)"), 3.0);
        assert_eq!(ev("floor(2.7)+ceil(2.1)+round(2.5)"), 8.0);
        assert_eq!(ev("min(3,5)+max(3,5)"), 8.0);
        assert_eq!(ev("pow(2,10)"), 1024.0);
        close("ln(e)", 1.0);
        close("exp(0)", 1.0);
        close("sin(pi/2)", 1.0);
        close("cos(0)", 1.0);
        close("atan(1)*4", std::f64::consts::PI);
        close("tau", std::f64::consts::TAU);
        close("SQRT(9)", 3.0);
    }

    #[test]
    fn degrees_suffix() {
        close("sin(30deg)", 0.5);
        close("cos(60 deg)", 0.5);
    }

    #[test]
    fn radix_input() {
        assert_eq!(ev("0xFF"), 255.0);
        assert_eq!(ev("0b101"), 5.0);
        assert_eq!(ev("0o17"), 15.0);
        assert_eq!(ev("0xff+1"), 256.0);
        assert!(eval("0x").is_err());
    }

    #[test]
    fn errors() {
        for bad in ["", "2+", "(1", "1)", "foo", "sin", "sin(1,2)", "min(1)", "2 3 x", "1..2", "notepad", "*3"] {
            assert!(eval(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn division_by_zero_is_not_shown() {
        assert!(ev("1/0").is_infinite());
        assert_eq!(format_number(ev("1/0")), None);
        assert_eq!(format_number(ev("sqrt(-1)")), None);
        assert_eq!(format_number(ev("0/0")), None);
        assert!(!looks_like_maths("1/0"));
    }

    #[test]
    fn formatting() {
        assert_eq!(shown("2+2"), "4");
        assert_eq!(shown("1/3"), "0.333333333333");
        assert_eq!(shown("0.1+0.2"), "0.3");
        assert_eq!(shown("-0"), "0");
        assert_eq!(shown("0*-1"), "0");
        assert_eq!(shown("1000000*1000000"), "1000000000000");
        assert_eq!(shown("2^70"), "1.18059162072e21");
        assert_eq!(shown("1/1000000"), "0.000001");
        assert_eq!(shown("1/1000000000"), "1e-9");
        assert_eq!(shown("1.5e-12"), "1.5e-12");
        assert_eq!(shown("-2.50"), "-2.5");
        assert_eq!(shown("pi"), "3.14159265359");
        assert_eq!(shown("123456.789"), "123456.789");
        assert_eq!(shown("100"), "100");
    }

    #[test]
    fn radix_outputs() {
        assert_eq!(radix_forms(255.0), Some(("0xFF".into(), "0b11111111".into())));
        assert_eq!(radix_forms(-5.0), Some(("-0x5".into(), "-0b101".into())));
        assert_eq!(radix_forms(0.5), None);
        assert_eq!(radix_forms(1e300), None);
    }

    #[test]
    fn unscoped_detection() {
        assert!(looks_like_maths("2+2"));
        assert!(looks_like_maths("sqrt(16)"));
        assert!(looks_like_maths("2pi"));
        assert!(looks_like_maths("10 * 3.5"));
        for no in ["notepad", "2", "7zip", "3.5", "1.1.1.1", "2026-12-25", "log2", "C:\\Windows", "firefox 2", "pi", "0xFF"] {
            assert!(!looks_like_maths(no), "{no}");
        }
    }

    fn run(text: &str, scoped: bool) -> Vec<Item> {
        let (store, opts, ready) = super::super::tests::cx_parts();
        let cfg = crate::config::Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let q = Query { raw: text.into(), text: text.into(), scope: if scoped { Some("calc") } else { None } };
        let mut out = Vec::new();
        Calc::default().query(&q, &cx, 8, &mut out);
        out
    }

    #[test]
    fn items() {
        let it = run("2+2", false);
        assert_eq!((it[0].title.as_str(), it[0].subtitle.as_str(), it[0].score), ("4", "= 2+2", DIRECT_SCORE - 1));
        assert_eq!(it[0].action, Action::call("calc", "copy:2+2"));
        assert!(it[0].more.iter().any(|m| m.label == "Copy as hex"));
        assert!(run("notepad", false).is_empty());
        assert!(run("1/0", false).is_empty());
        assert_eq!(run("2.5*2", true)[0].title, "5");
        let bad = run("2+", true);
        assert_eq!(bad[0].title, "Not a valid expression");
        assert_eq!(bad[0].action, Action::SetQuery("2+".into()));
        assert_eq!(run("1/0", true)[0].title, "Not a valid expression");
        assert!(!run("1/4", true)[0].more.iter().any(|m| m.label == "Copy as hex"));
    }
}
