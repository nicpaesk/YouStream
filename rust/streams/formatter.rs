//! Parse AIOStreams-style templates once for the whole set of playback rows.
//! Only known operators are evaluated. Provider values never enter the parser.
use super::{guard, modifiers};
use serde_json::Value;

pub(super) const NEW_LINE: char = '\u{11}';
const REMOVE_LINE: char = '\u{12}';

pub(super) fn capped(s: &str, limit: usize) -> &str {
    if s.len() <= limit {
        return s;
    }
    let mut remaining = limit;
    for (i, c) in s.char_indices() {
        if remaining < c.len_utf16() {
            return &s[..i];
        }
        remaining -= c.len_utf16();
    }
    s
}
pub(super) fn stringify(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(stringify).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
        Value::Number(n) if n.is_f64() => n.as_f64().unwrap().to_string(),
        _ => v.to_string(),
    }
}
pub(super) fn present(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    }
}
fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Null => false,
        _ => true,
    }
}
pub(super) fn unquote(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'\'' | b'"') && b[0] == b[b.len() - 1] {
        Some(&s[1..s.len() - 1])
    } else {
        None
    }
}

pub(super) struct Template(Vec<Node>);
enum Node {
    Text(String),
    Group(Template),
    Expression(Expr),
}
struct Expr {
    operands: Vec<Operand>,
    branches: Vec<Template>,
}
struct Operand {
    source: String,
    field: Option<(String, String)>,
    join: String,
    mods: Vec<(String, String)>,
    fallback: bool,
}

// The recursion and scan limits also bound work on malformed user templates.
fn skip(b: &[u8], start: usize, level: u8, budget: &mut usize) -> Option<usize> {
    if level > 32 {
        return None;
    }
    let open = b[start];
    let quote = open != b'{';
    let group = !quote && b.get(start + 1) == Some(&b'?');
    let mut i = start + if group { 2 } else { 1 };
    let mut parens = 0usize;
    let (mut prev, mut prev2) = (0, 0);
    while i < b.len() {
        *budget = budget.checked_sub(1)?;
        let c = b[i];
        if quote {
            if c == open {
                return Some(i + 1);
            }
            if c == b'\\' {
                i += 2;
                continue;
            }
        } else if group {
            if c == b'?' && b.get(i + 1) == Some(&b'}') {
                return Some(i + 2);
            }
        } else {
            if c == b'}' && parens == 0 {
                return Some(i + 1);
            }
            if matches!(c, b'"' | b'\'')
                && (parens > 0 || prev == b'[' || (prev == b'|' && prev2 == b'|'))
            {
                i = skip(b, i, level + 1, budget)?;
                (prev2, prev) = (prev, c);
                continue;
            }
            if c == b'(' {
                parens += 1;
            }
            if c == b')' {
                parens = parens.saturating_sub(1);
            }
        }
        if c == b'{' {
            if let Some(next) = skip(b, i, level + 1, budget) {
                (prev2, prev) = (prev, b'}');
                i = next;
                continue;
            } else if !quote && !group {
                return None;
            }
        }
        if !c.is_ascii_whitespace() {
            (prev2, prev) = (prev, c);
        }
        i += 1;
    }
    None
}

fn split_chain(body: &str) -> (Vec<&str>, Option<&str>) {
    let b = body.as_bytes();
    let mut tokens = Vec::new();
    let (mut i, mut from, mut quote, mut depth) = (0, 0, 0, 0i32);
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == quote {
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' if depth > 0 => quote = c,
                b'(' | b'{' => depth += 1,
                b')' | b'}' => depth -= 1,
                b':' if depth == 0 && b.get(i + 1) == Some(&b':') => {
                    tokens.push(body[from..i].trim());
                    i += 2;
                    from = i;
                    continue;
                }
                b'[' if depth == 0 && body[i + 1..].trim_start().starts_with('"') => {
                    tokens.push(body[from..i].trim());
                    return (tokens, Some(&body[i + 1..]));
                }
                _ => (),
            }
        }
        i += 1;
    }
    tokens.push(body[from..].trim());
    (tokens, None)
}

fn parse_expr(body: &str, depth: u8, level: u8, budget: &mut usize) -> Option<Node> {
    let (tokens, check) = split_chain(body.trim());
    let mut branches = Vec::new();
    if let Some(mut block) = check {
        loop {
            block = block.trim_start();
            if !block.starts_with('"') || branches.len() >= 3 {
                return None;
            }
            let end = skip(block.as_bytes(), 0, 0, budget)?;
            let s = block[1..end - 1].replace("\\\"", "\"");
            branches.push(if depth >= 5 {
                Template(vec![Node::Text(s)])
            } else {
                Template::parse_inner(&s, depth + 1, level + 1, budget)
            });
            block = block[end..].trim_start();
            if block == "]" && branches.len() >= 2 {
                break;
            }
            block = block.strip_prefix("||")?;
        }
    }
    if tokens.len() == 1 && check.is_none() {
        if tokens[0].eq_ignore_ascii_case("tools.newline") {
            return Some(Node::Text(NEW_LINE.into()));
        }
        if tokens[0].eq_ignore_ascii_case("tools.removeline") {
            return Some(Node::Text(REMOVE_LINE.into()));
        }
    }
    let mut operands = Vec::new();
    let mut join = String::new();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        i += 1;
        let mut op = if let Some(literal) = unquote(token) {
            Operand {
                source: literal.into(),
                field: None,
                join: std::mem::take(&mut join),
                mods: vec![],
                fallback: false,
            }
        } else {
            let (s, k) = token.split_once('.')?;
            for part in [s, k] {
                if part.is_empty()
                    || part.as_bytes()[0].is_ascii_digit()
                    || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return None;
                }
            }
            Operand {
                source: token.into(),
                field: Some((s.to_ascii_lowercase(), k.to_ascii_lowercase())),
                join: std::mem::take(&mut join),
                mods: vec![],
                fallback: false,
            }
        };
        while i < tokens.len() {
            let src = tokens[i];
            i += 1;
            let lower = src.to_lowercase();
            if matches!(
                lower.as_str(),
                "and" | "or" | "xor" | "neq" | "equal" | "left" | "right"
            ) && i < tokens.len()
            {
                join = lower;
                break;
            }
            op.fallback |= lower.starts_with("default(");
            op.mods.push((src.to_owned(), lower));
        }
        operands.push(op);
    }
    Some(Node::Expression(Expr { operands, branches }))
}

impl Operand {
    fn presence(&self, scope: &Value) -> bool {
        self.fallback
            || self
                .field
                .as_ref()
                .is_none_or(|(s, k)| present(&scope[s][k]))
    }
    fn resolve(&self, scope: &Value) -> Result<Value, String> {
        let mut v = if let Some((s, k)) = &self.field {
            let Some(section) = scope.get(s) else {
                return Err(format!(
                    "{{unknown_variableType({})}}",
                    self.source.split('.').next().unwrap()
                ));
            };
            let Some(value) = section.get(k) else {
                return Err(format!("{{unknown_propertyName({})}}", self.source));
            };
            let mut v = value.clone();
            let scrub = |item: &mut Value| {
                if let Value::String(s) = item {
                    s.retain(|c| c != NEW_LINE && c != REMOVE_LINE);
                }
            };
            if let Value::Array(a) = &mut v {
                a.iter_mut().for_each(scrub);
            } else {
                scrub(&mut v);
            }
            v
        } else {
            Value::from(self.source.as_str())
        };
        for (src, lower) in &self.mods {
            let Some(mut result) = modifiers::apply(src, lower, &v, scope) else {
                let kind = match v {
                    Value::Null => return Ok(Value::from("")),
                    Value::Bool(_) => "boolean",
                    Value::Number(_) => "number",
                    Value::String(_) => "string",
                    Value::Array(_) => "array",
                    Value::Object(_) => "object",
                };
                return Err(format!("{{unknown_{kind}_modifier({src})}}"));
            };
            if let Value::String(s) = &mut result {
                s.truncate(capped(s, 8000).len());
            }
            v = result;
        }
        Ok(v)
    }
}
impl Expr {
    fn resolve(&self, scope: &Value) -> Result<(Value, bool), String> {
        let mut result = self.operands[0].resolve(scope)?;
        let mut has = self.operands[0].presence(scope);
        if self.operands.len() > 1 {
            let first = &self.operands[1].join;
            let uniform = self.operands[1..].iter().all(|o| o.join == *first);
            for op in &self.operands[1..] {
                let join = op.join.as_str();
                has = if join == "or" {
                    has || op.presence(scope)
                } else {
                    has && op.presence(scope)
                };
                if uniform
                    && ((join == "and" && result == false) || (join == "or" && result == true))
                {
                    continue;
                }
                let other = op.resolve(scope)?;
                result = match join {
                    "and" => {
                        if truthy(&result) {
                            other
                        } else {
                            result
                        }
                    }
                    "or" => {
                        if truthy(&result) {
                            result
                        } else {
                            other
                        }
                    }
                    "xor" => Value::Bool(truthy(&result) != truthy(&other)),
                    "equal" => Value::Bool(result == other),
                    "neq" => Value::Bool(result != other),
                    "left" => result,
                    _ => other,
                };
            }
        }
        Ok((result, has))
    }
}

impl Template {
    pub(super) fn parse(text: &str) -> Self {
        Self::parse_inner(text, 0, 0, &mut 65536)
    }
    fn parse_inner(text: &str, depth: u8, level: u8, budget: &mut usize) -> Self {
        if level > 20 {
            return Self(vec![Node::Text(text.to_owned())]);
        }
        let mut nodes = Vec::new();
        let mut start = 0;
        let mut pos = 0;
        while let Some(found) = text[pos..].find('{') {
            let i = pos + found;
            let Some(end) = skip(text.as_bytes(), i, 0, budget) else {
                pos = i + 1;
                continue;
            };
            let node = if text.as_bytes().get(i + 1) == Some(&b'?') {
                Some(Node::Group(Self::parse_inner(
                    &text[i + 2..end - 2],
                    depth,
                    level + 1,
                    budget,
                )))
            } else {
                parse_expr(&text[i + 1..end - 1], depth, level, budget)
            };
            if let Some(node) = node {
                if i > start {
                    nodes.push(Node::Text(text[start..i].replace("\\n", "\n")));
                }
                nodes.push(node);
                start = end;
            }
            pos = end;
        }
        if start < text.len() {
            nodes.push(Node::Text(text[start..].replace("\\n", "\n")));
        }
        Self(nodes)
    }
    fn emit(&self, scope: &Value, protect: bool, group: bool, out: &mut String) {
        let start = out.len();
        for node in &self.0 {
            if out.len() > 65536 {
                break;
            }
            match node {
                Node::Text(s) => out.push_str(s),
                Node::Group(group) => group.emit(scope, protect, true, out),
                Node::Expression(expr) => {
                    let (v, has) = match expr.resolve(scope) {
                        Ok(res) => res,
                        Err(err) => {
                            out.push_str(&err);
                            continue;
                        }
                    };
                    if expr.branches.is_empty() {
                        if group && !has {
                            out.truncate(start);
                            return;
                        }
                        let s = stringify(&v);
                        if protect {
                            out.push_str(&guard(&s));
                        } else {
                            out.push_str(&s);
                        }
                    } else {
                        let branch = if !present(&v) {
                            2
                        } else if let Some(b) = v.as_bool() {
                            usize::from(!b)
                        } else {
                            out.push_str(&format!(
                                "{{cannot_coerce_boolean_for_check_from({})}}",
                                stringify(&v)
                            ));
                            continue;
                        };
                        if let Some(t) = expr.branches.get(branch) {
                            t.emit(scope, protect, false, out);
                        }
                    }
                }
            }
        }
    }
    pub(super) fn render(&self, scope: &Value, protect: bool, limit: usize) -> String {
        let mut out = String::new();
        self.emit(scope, protect, false, &mut out);
        let mut cleaned = out
            .split('\n')
            .filter(|s| !s.trim().is_empty() && !s.contains(REMOVE_LINE))
            .collect::<Vec<_>>()
            .join("\n")
            .replace(NEW_LINE, "\n");
        cleaned.truncate(capped(&cleaned, limit).len());
        cleaned
    }
}
