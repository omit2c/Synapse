//! ABAP classes, methods and handlers, and what each reads, writes and calls. Shortcuts are
//! marked `ponytail:`. What is not followed is a gap when it could change the answer.

use std::collections::{HashMap, HashSet};

use super::lex::{fail, group_end, Kind, Token};
use super::{base_name, edge, fact, gap, key, object_name};
use crate::graph::Analysis;

/// Classes of the file, by lowercase name.
type Classes = HashMap<String, Class>;

#[derive(Default)]
struct Class {
    public: bool,
    methods: HashMap<String, Method>,
}

#[derive(Default, Clone)]
struct Method {
    /// `alias`, `operation` of the behavior operation this method handles.
    handler: Option<(String, String)>,
    /// ponytail: parameter names only; their types are not read.
    params: Vec<String>,
}

/// The method whose body is being read.
struct Scope {
    key: String,
    kind: &'static str,
    name: String,
    start: u32,
    class: String,
    declared: HashSet<String>,
    /// Class of each variable with a known type, lowercase.
    types: HashMap<String, String>,
    reported: HashSet<String>,
}

/// A class implementation that has not ended yet.
struct Open {
    name: String,
    line: u32,
    global: bool,
}

/// The facts and edges of one ABAP file. The pool is the global class of a `.clas.abap` file,
/// or the object named by the file otherwise.
pub fn analyze(system: &str, path: &str, text: &str) -> Result<Analysis, String> {
    let statements = statements(tokens(text)?);
    let mut out = Analysis::default();
    let (mut classes, pool) = declarations(system, &statements, &mut out);
    // A class implemented here but declared nowhere in the file is local too.
    for statement in &statements {
        if statement[0].word("CLASS") && word_at(statement, 2, "IMPLEMENTATION") {
            if let Some(name) = word(statement, 1) {
                classes
                    .entry(name.text.to_lowercase())
                    .or_insert_with(Class::default);
            }
        }
    }
    let pool = pool.unwrap_or_else(|| object_name(base_name(path)));
    let mut class: Option<Open> = None;
    let mut scope: Option<Scope> = None;
    for statement in &statements {
        let head = statement[0].upper();
        if head == "CLASS" && word_at(statement, 2, "IMPLEMENTATION") {
            if let Some(name) = word(statement, 1) {
                let global = name.text.eq_ignore_ascii_case(&pool);
                class = Some(Open {
                    name: name.text.clone(),
                    line: statement[0].line,
                    global,
                });
            }
        } else if head == "ENDCLASS" {
            if let Some(open) = class.take() {
                if open.global {
                    out.facts.push(fact(
                        key(system, "CLAS", &open.name),
                        "class",
                        &open.name,
                        open.line,
                        statement[0].line,
                    ));
                }
            }
        } else if head == "METHOD" {
            if let (Some(open), None) = (&class, &scope) {
                let name = word(statement, 1).map_or(String::new(), |t| t.text.clone());
                let method = classes
                    .get(&open.name.to_lowercase())
                    .and_then(|c| c.methods.get(&name.to_lowercase()))
                    .cloned()
                    .unwrap_or_default();
                let kind = if method.handler.is_some() {
                    "handler"
                } else {
                    "method"
                };
                scope = Some(Scope {
                    key: method_key(system, &pool, &open.name, &name, &classes),
                    kind,
                    name,
                    start: statement[0].line,
                    class: open.name.clone(),
                    declared: method.params.into_iter().collect(),
                    types: HashMap::new(),
                    reported: HashSet::new(),
                });
            }
        } else if head == "ENDMETHOD" {
            if let Some(done) = scope.take() {
                out.facts.push(fact(
                    done.key,
                    done.kind,
                    &done.name,
                    done.start,
                    statement[0].line,
                ));
            }
        } else if let Some(current) = scope.as_mut() {
            read(system, &pool, &classes, statement, current, &mut out);
        }
    }
    if let Some(open) = scope {
        return Err(fail(open.start, "method is not closed"));
    }
    if let Some(open) = class {
        return Err(fail(open.line, "class is not closed"));
    }
    Ok(out)
}

/// Splits the text into tokens. Comments and template text are dropped; `{ }` in a template
/// keeps its expression tokens, so a call inside a template is still seen.
struct Lexer<'a> {
    chars: &'a [char],
    at: usize,
    line: u32,
    out: Vec<Token>,
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut lexer = Lexer {
        chars: &chars,
        at: 0,
        line: 1,
        out: Vec::new(),
    };
    while lexer.at < chars.len() {
        lexer.step()?;
    }
    Ok(lexer.out)
}

impl Lexer<'_> {
    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.at + offset).copied()
    }

    fn push(&mut self, kind: Kind, text: String, line: u32) {
        self.out.push(Token { kind, text, line });
    }

    fn step(&mut self) -> Result<(), String> {
        let c = self.chars[self.at];
        let next = self.peek(1);
        let column_one = self.at == 0 || self.chars[self.at - 1] == '\n';
        if c == '\n' {
            self.line += 1;
            self.at += 1;
        } else if c.is_whitespace() {
            self.at += 1;
        } else if (c == '*' && column_one) || c == '"' {
            while self.peek(0).is_some_and(|c| c != '\n') {
                self.at += 1;
            }
        } else if c == '\'' || c == '`' {
            self.string(c)?;
        } else if c == '|' {
            self.template()?;
        } else if c.is_alphanumeric()
            || c == '_'
            || c == '$'
            || (c == '/' && next.is_some_and(char::is_alphanumeric))
        {
            self.word();
        } else {
            self.punct(c, next);
        }
        Ok(())
    }

    fn string(&mut self, quote: char) -> Result<(), String> {
        let start = self.line;
        let mut text = String::new();
        self.at += 1;
        loop {
            match self.peek(0) {
                None => return Err(fail(start, "string is not closed")),
                Some(c) if c == quote => {
                    if self.peek(1) == Some(quote) {
                        text.push(c);
                        self.at += 2;
                    } else {
                        self.at += 1;
                        break;
                    }
                }
                Some(c) => {
                    if c == '\n' {
                        self.line += 1;
                    }
                    text.push(c);
                    self.at += 1;
                }
            }
        }
        self.push(Kind::Str, text, start);
        Ok(())
    }

    fn word(&mut self) {
        let start = self.at;
        self.at += 1;
        loop {
            match self.peek(0) {
                Some(c) if c.is_alphanumeric() || matches!(c, '_' | '$' | '/' | '~') => {
                    self.at += 1
                }
                Some('-') if self.peek(1).is_some_and(char::is_alphabetic) => self.at += 1,
                _ => break,
            }
        }
        let text: String = self.chars[start..self.at].iter().collect();
        let line = self.line;
        self.push(Kind::Word, text, line);
    }

    fn punct(&mut self, c: char, next: Option<char>) {
        let pair: String = [c, next.unwrap_or(' ')].iter().collect();
        let len = if ["=>", "->", "<>", "<=", ">=", "**", "&&", "##"].contains(&pair.as_str()) {
            2
        } else {
            1
        };
        let text: String = self.chars[self.at..self.at + len].iter().collect();
        let line = self.line;
        self.at += len;
        self.push(Kind::Punct, text, line);
    }

    /// `|text {expression} text|`: the text is skipped, the expressions are lexed.
    fn template(&mut self) -> Result<(), String> {
        let start = self.line;
        self.at += 1;
        loop {
            match self.peek(0) {
                None => return Err(fail(start, "template is not closed")),
                Some('|') => {
                    self.at += 1;
                    return Ok(());
                }
                Some('\\') => self.at += 2,
                Some('{') => {
                    self.at += 1;
                    self.expression(start)?;
                }
                Some('\n') => {
                    self.line += 1;
                    self.at += 1;
                }
                Some(_) => self.at += 1,
            }
        }
    }

    fn expression(&mut self, start: u32) -> Result<(), String> {
        let mut depth = 0i32;
        loop {
            match self.peek(0) {
                None => return Err(fail(start, "template expression is not closed")),
                Some('}') if depth == 0 => {
                    self.at += 1;
                    return Ok(());
                }
                _ => {}
            }
            let before = self.out.len();
            self.step()?;
            for token in &self.out[before..] {
                if token.punct("{") {
                    depth += 1;
                } else if token.punct("}") {
                    depth -= 1;
                }
            }
        }
    }
}

/// Statements end at `.`. A chained statement, `HEAD: a, b.`, becomes one statement per item,
/// each starting with the head.
fn statements(tokens: Vec<Token>) -> Vec<Vec<Token>> {
    let mut split = Vec::new();
    let mut current = Vec::new();
    for token in tokens {
        if token.punct(".") {
            if !current.is_empty() {
                split.push(std::mem::take(&mut current));
            }
        } else {
            current.push(token);
        }
    }
    if !current.is_empty() {
        split.push(current);
    }
    split.into_iter().flat_map(chained).collect()
}

fn chained(statement: Vec<Token>) -> Vec<Vec<Token>> {
    if statement.len() < 3 || !statement[1].punct(":") {
        return vec![statement];
    }
    let head = statement[0].clone();
    let mut items: Vec<Vec<Token>> = vec![Vec::new()];
    let mut depth = 0i32;
    for token in &statement[2..] {
        if token.punct("(") || token.punct("[") {
            depth += 1;
        } else if token.punct(")") || token.punct("]") {
            depth -= 1;
        }
        if depth == 0 && token.punct(",") {
            items.push(Vec::new());
        } else if let Some(item) = items.last_mut() {
            item.push(token.clone());
        }
    }
    items
        .into_iter()
        .map(|item| {
            let mut statement = vec![head.clone()];
            statement.extend(item);
            statement
        })
        .collect()
}

/// Pass one: the classes of the file, their methods and handlers, and `FOR BEHAVIOR OF`.
fn declarations(
    system: &str,
    statements: &[Vec<Token>],
    out: &mut Analysis,
) -> (Classes, Option<String>) {
    let mut classes = Classes::new();
    let mut pool = None;
    let mut current: Option<String> = None;
    for statement in statements {
        let head = statement[0].upper();
        if head == "CLASS" && word_at(statement, 2, "DEFINITION") {
            current = None;
            let Some(name) = word(statement, 1) else {
                continue;
            };
            if statement
                .iter()
                .any(|t| t.word("DEFERRED") || t.word("LOAD"))
            {
                continue;
            }
            let public = statement.iter().any(|t| t.word("PUBLIC"));
            if public {
                if pool.is_none() {
                    pool = Some(name.text.clone());
                }
                let behavior = statement
                    .windows(3)
                    .position(|w| w[0].word("FOR") && w[1].word("BEHAVIOR") && w[2].word("OF"));
                if let Some(at) = behavior {
                    if let Some(root) = word(statement, at + 3) {
                        let target = key(system, "BDEF", &root.text);
                        out.edges.push(edge(
                            &key(system, "CLAS", &name.text),
                            "implements",
                            target,
                            statement[at].line,
                        ));
                    }
                }
            }
            classes.insert(
                name.text.to_lowercase(),
                Class {
                    public,
                    methods: HashMap::new(),
                },
            );
            current = Some(name.text.to_lowercase());
        } else if head == "ENDCLASS" {
            current = None;
        } else if head == "METHODS" || head == "CLASS-METHODS" {
            let class = current.as_ref().and_then(|lower| classes.get_mut(lower));
            if let (Some(class), Some(name)) = (class, word(statement, 1)) {
                class
                    .methods
                    .insert(name.text.to_lowercase(), method_of(statement));
            }
        }
    }
    (classes, pool)
}

/// The handler and parameter names of one `METHODS` item.
fn method_of(statement: &[Token]) -> Method {
    let handler = statement.iter().enumerate().find_map(|(at, token)| {
        if !token.is_word() {
            return None;
        }
        let (alias, operation) = token.text.split_once('~')?;
        let before = &statement[at.checked_sub(1)?];
        let names_handler = before.word("ACTION") || before.word("FUNCTION") || before.word("FOR");
        names_handler.then(|| (alias.to_string(), operation.to_string()))
    });
    let mut params = Vec::new();
    for (at, token) in statement.iter().enumerate() {
        let names = ["IMPORTING", "EXPORTING", "CHANGING", "RETURNING"]
            .iter()
            .any(|word| token.word(word));
        if names {
            if let Some(name) = word(statement, at + 1) {
                params.push(name.text.to_lowercase());
            }
        }
        if token.word("VALUE") && word_punct(statement, at + 1, "(") {
            if let Some(name) = word(statement, at + 2) {
                params.push(name.text.to_lowercase());
            }
        }
    }
    Method { handler, params }
}

/// The key of a method: the handler key for a handler, `CLAS/POOL#CLASS=>NAME` for a local class,
/// `CLAS/CLASS#NAME` for a global one.
fn method_key(system: &str, pool: &str, class: &str, method: &str, classes: &Classes) -> String {
    let known = classes.get(&class.to_lowercase());
    let handler = known
        .and_then(|c| c.methods.get(&method.to_lowercase()))
        .and_then(|m| m.handler.clone());
    if let Some((alias, operation)) = handler {
        return key(system, "CLAS", &format!("{pool}#{alias}~{operation}"));
    }
    match known {
        Some(c) if !c.public => key(system, "CLAS", &format!("{pool}#{class}=>{method}")),
        _ => key(system, "CLAS", &format!("{class}#{method}")),
    }
}

/// Reads one statement of a method body and records its calls, reads and writes.
fn read(
    system: &str,
    pool: &str,
    classes: &Classes,
    statement: &[Token],
    scope: &mut Scope,
    out: &mut Analysis,
) {
    note_declarations(statement, scope);
    let caller = scope.key.clone();
    let first = statement[0].upper();
    let select = statement.iter().any(|t| t.word("SELECT"));

    // Writes by the statement's first word. `DELETE itab` and `MODIFY itab FROM wa` on an internal
    // table write nothing, so declared names are skipped.
    let written = match first.as_str() {
        "INSERT" if word_at(statement, 1, "INTO") => statement.get(2),
        "INSERT" if word(statement, 1).is_some() && word_at(statement, 2, "FROM") => {
            statement.get(1)
        }
        "INSERT" if word_punct(statement, 1, "(") => statement.get(1),
        "UPDATE" => statement.get(1),
        "DELETE" if word_at(statement, 1, "FROM") => statement.get(2),
        "MODIFY" if !word_at(statement, 1, "ENTITIES") && word_at(statement, 2, "FROM") => {
            statement.get(1)
        }
        _ => None,
    };
    if let Some(target) = written.filter(|t| t.punct("(")) {
        out.gaps.push(gap(target.line, "dynamic table name"));
    }
    if let Some(target) = written.filter(|t| {
        t.is_word() && !t.word("TABLE") && !scope.declared.contains(&t.text.to_lowercase())
    }) {
        out.edges.push(edge(
            &caller,
            "writes",
            key(system, "DATA", &target.text),
            target.line,
        ));
    }
    // Entity manipulation language: READ and MODIFY ENTITIES OF name, and EXECUTE in an ENTITY part.
    if (first == "READ" || first == "MODIFY")
        && word_at(statement, 1, "ENTITIES")
        && word_at(statement, 2, "OF")
    {
        if let Some(root) = word(statement, 3) {
            let kind = if first == "READ" { "reads" } else { "writes" };
            out.edges.push(edge(
                &caller,
                kind,
                key(system, "DATA", &root.text),
                root.line,
            ));
        }
    }
    let root = (0..statement.len())
        .find(|&at| word_at(statement, at, "ENTITIES") && word_at(statement, at + 1, "OF"))
        .and_then(|at| word(statement, at + 2));
    for at in 0..statement.len() {
        let token = &statement[at];
        if let Some(root) = root {
            let execute = token.word("ENTITY") && word_at(statement, at + 2, "EXECUTE");
            if let (true, Some(alias), Some(operation)) =
                (execute, word(statement, at + 1), word(statement, at + 3))
            {
                let target = key(
                    system,
                    "BDEF",
                    &format!("{}#{}~{}", root.text, alias.text, operation.text),
                );
                out.edges
                    .push(edge(&caller, "calls", target, operation.line));
            }
        }

        // CALL FUNCTION 'NAME'
        if token.word("CALL") && word_at(statement, at + 1, "FUNCTION") {
            match statement.get(at + 2) {
                Some(name) if name.kind == Kind::Str => {
                    out.edges.push(edge(
                        &caller,
                        "calls",
                        key(system, "FUNC", &name.text),
                        name.line,
                    ));
                }
                Some(_) => out.gaps.push(gap(token.line, "dynamic function name")),
                None => {}
            }
        }
        // SELECT ... FROM name and JOIN name read the table. `@` marks a host variable.
        if select && (token.word("FROM") || token.word("JOIN")) {
            match statement.get(at + 1) {
                Some(target) if target.punct("(") => {
                    out.gaps.push(gap(target.line, "dynamic table name"))
                }
                Some(target)
                    if target.is_word()
                        && !scope.declared.contains(&target.text.to_lowercase()) =>
                {
                    out.edges.push(edge(
                        &caller,
                        "reads",
                        key(system, "DATA", &target.text),
                        target.line,
                    ));
                }
                _ => {}
            }
        }
        // CALL METHOD (variable)=>name, the class chosen at run time
        if token.punct("(") && at > 0 && statement[at - 1].word("METHOD") {
            if let Some(close) = group_end(statement, at) {
                if word_punct(statement, close, "=>") {
                    out.gaps.push(gap(token.line, "dynamic class name"));
                }
            }
        }
        // Class=>method( and CALL METHOD Class=>method
        if let (Some(class), true) = (word(statement, at), word_punct(statement, at + 1, "=>")) {
            if let Some(method) = word(statement, at + 2) {
                let call = word_punct(statement, at + 3, "(")
                    || word_at(statement, at.wrapping_sub(1), "METHOD");
                if call {
                    let target = method_key(system, pool, &class.text, &method.text, classes);
                    out.edges.push(edge(&caller, "calls", target, method.line));
                }
            }
        }
        // NEW class( )->method( )
        if token.word("NEW") && word_punct(statement, at + 2, "(") {
            if let (Some(class), Some(close)) =
                (word(statement, at + 1), group_end(statement, at + 2))
            {
                if word_punct(statement, close, "->") {
                    if let Some(method) = word(statement, close + 1) {
                        let target = method_key(system, pool, &class.text, &method.text, classes);
                        out.edges.push(edge(&caller, "calls", target, method.line));
                    }
                }
            }
        }
        // ->( : a method chosen at run time
        if token.punct("->") && word_punct(statement, at + 1, "(") {
            out.gaps.push(gap(token.line, "dynamic method name"));
        }
        // variable->method( and me->method(
        if let (Some(var), true) = (word(statement, at), word_punct(statement, at + 1, "->")) {
            if let (Some(method), true) =
                (word(statement, at + 2), word_punct(statement, at + 3, "("))
            {
                let lower = var.text.to_lowercase();
                if lower == "me" {
                    let target = method_key(system, pool, &scope.class, &method.text, classes);
                    out.edges.push(edge(&caller, "calls", target, method.line));
                } else if let Some(class) = scope.types.get(&lower).cloned() {
                    let target = method_key(system, pool, &class, &method.text, classes);
                    out.edges.push(edge(&caller, "calls", target, method.line));
                } else if scope.reported.insert(lower) {
                    // ponytail: a variable typed by an attribute or a parameter is not followed.
                    out.gaps
                        .push(gap(var.line, "method call on a variable of unknown type"));
                }
            }
        }
        // method( of the own class, without a qualifier
        if let Some(method) = word(statement, at) {
            let qualified = at > 0
                && (statement[at - 1].punct("->")
                    || statement[at - 1].punct("=>")
                    || statement[at - 1].word("NEW"));
            let own = classes
                .get(&scope.class.to_lowercase())
                .is_some_and(|c| c.methods.contains_key(&method.text.to_lowercase()));
            // ponytail: unqualified calls reach only the methods of the same class.
            if own && !qualified && word_punct(statement, at + 1, "(") {
                let target = method_key(system, pool, &scope.class, &method.text, classes);
                out.edges.push(edge(&caller, "calls", target, method.line));
            }
        }
    }
}

/// Names declared in the statement, and the classes of variables typed by it.
fn note_declarations(statement: &[Token], scope: &mut Scope) {
    for (at, token) in statement.iter().enumerate() {
        if !(token.word("DATA") || token.word("CONSTANTS") || token.word("STATICS")) {
            continue;
        }
        if word_punct(statement, at + 1, "(") {
            if let Some(name) = word(statement, at + 2) {
                scope.declared.insert(name.text.to_lowercase());
            }
        } else if at == 0 {
            if let Some(name) = word(statement, at + 1) {
                scope.declared.insert(name.text.to_lowercase());
            }
        }
    }
    let typed = statement.first().is_some_and(|t| t.word("DATA"))
        && word_at(statement, 2, "TYPE")
        && word_at(statement, 3, "REF")
        && word_at(statement, 4, "TO");
    if typed {
        if let (Some(var), Some(class)) = (word(statement, 1), word(statement, 5)) {
            scope
                .types
                .insert(var.text.to_lowercase(), class.text.to_lowercase());
        }
    }
    for at in 0..statement.len() {
        if !(statement[at].punct("=") && word_at(statement, at + 1, "NEW")) {
            continue;
        }
        let Some(class) = word(statement, at + 2) else {
            continue;
        };
        // DATA(var) = NEW class( ) declares var; otherwise the word before = is the variable.
        let declared_inline = at >= 4
            && statement[at - 1].punct(")")
            && statement[at - 3].punct("(")
            && statement[at - 4].word("DATA");
        let var = if declared_inline {
            statement.get(at - 2)
        } else {
            at.checked_sub(1).and_then(|p| statement.get(p))
        };
        if let Some(var) = var.filter(|t| t.is_word()) {
            scope
                .types
                .insert(var.text.to_lowercase(), class.text.to_lowercase());
        }
    }
}

fn word(tokens: &[Token], at: usize) -> Option<&Token> {
    tokens.get(at).filter(|t| t.is_word())
}

fn word_at(tokens: &[Token], at: usize, text: &str) -> bool {
    tokens.get(at).is_some_and(|t| t.word(text))
}

fn word_punct(tokens: &[Token], at: usize, mark: &str) -> bool {
    tokens.get(at).is_some_and(|t| t.punct(mark))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCALS: &str =
        include_str!("../../../fixtures/shipping/erp/#acme#bp_shipment.clas.locals_imp.abap");
    const GLOBAL_BP: &str =
        include_str!("../../../fixtures/shipping/erp/#acme#bp_shipment.clas.abap");
    const UTIL: &str = include_str!("../../../fixtures/shipping/erp/zcl_shipment_util.clas.abap");

    fn run(path: &str, text: &str) -> Analysis {
        analyze("ERP", path, text).unwrap()
    }

    fn edges(analysis: &Analysis) -> Vec<(String, String, String, u32)> {
        analysis
            .edges
            .iter()
            .map(|edge| {
                (
                    edge.source_key.clone(),
                    edge.kind.clone(),
                    edge.target_key.clone(),
                    edge.start_line,
                )
            })
            .collect()
    }

    fn fact_of(analysis: &Analysis, key: &str) -> Option<(String, u32, u32)> {
        analysis
            .facts
            .iter()
            .find(|fact| fact.key == key)
            .map(|fact| (fact.kind.clone(), fact.start_line, fact.end_line))
    }

    #[test]
    fn locals_name_their_handlers_methods_calls_reads_and_writes() {
        let analysis = run("erp/#acme#bp_shipment.clas.locals_imp.abap", LOCALS);
        let accept = "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT";
        assert_eq!(fact_of(&analysis, accept), Some(("handler".into(), 18, 31)));
        assert_eq!(
            fact_of(
                &analysis,
                "sap:ERP/CLAS//ACME/BP_SHIPMENT#LHC_SHIPMENT=>FREIGHTOF"
            ),
            Some(("method".into(), 49, 52))
        );
        assert_eq!(
            fact_of(
                &analysis,
                "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~RECALCFREIGHT"
            ),
            Some(("handler".into(), 33, 36))
        );
        assert_eq!(
            fact_of(
                &analysis,
                "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~SETSHIPMENTNUMBER"
            ),
            Some(("handler".into(), 38, 42))
        );
        assert_eq!(
            fact_of(
                &analysis,
                "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~VALIDATECARRIER"
            ),
            Some(("handler".into(), 44, 47))
        );
        assert_eq!(
            fact_of(&analysis, "sap:ERP/CLAS//ACME/BP_SHIPMENT#LHC_SHIPMENT"),
            None
        );

        let found = edges(&analysis);
        let has = |source: &str, kind: &str, target: &str, line: u32| {
            found
                .iter()
                .any(|e| e.0 == source && e.1 == kind && e.2 == target && e.3 == line)
        };
        assert!(has(
            accept,
            "calls",
            "sap:ERP/CLAS/ZCL_SHIPMENT_UTIL#CALCULATE",
            20
        ));
        assert!(has(
            accept,
            "calls",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#LHC_SHIPMENT=>FREIGHTOF",
            21
        ));
        assert!(has(accept, "reads", "sap:ERP/DATA/ZSHIPMENT", 22));
        assert!(has(accept, "calls", "sap:ERP/FUNC/Z_SHIPMENT_NOTIFY", 25));
        assert!(has(accept, "writes", "sap:ERP/DATA//ACME/R_SHIPMENT", 27));
        assert!(has(
            accept,
            "calls",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~RECALCFREIGHT",
            29
        ));
        assert!(has(
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~RECALCFREIGHT",
            "writes",
            "sap:ERP/DATA/ZSHIPMENT",
            34
        ));
        assert!(has(
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~SETSHIPMENTNUMBER",
            "reads",
            "sap:ERP/DATA//ACME/R_SHIPMENT",
            39
        ));
        assert!(has(
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#LHC_SHIPMENT=>FREIGHTOF",
            "calls",
            "sap:ERP/CLAS/ZCL_SHIPMENT_UTIL#CALCULATE",
            51
        ));
        let gaps: Vec<(u32, &str)> = analysis
            .gaps
            .iter()
            .map(|g| (g.start_line, g.reason.as_str()))
            .collect();
        assert_eq!(gaps, [(46, "dynamic class name")]);
    }

    #[test]
    fn a_global_class_has_a_class_fact_and_its_implementation_edge() {
        let analysis = run("erp/#acme#bp_shipment.clas.abap", GLOBAL_BP);
        assert_eq!(
            fact_of(&analysis, "sap:ERP/CLAS//ACME/BP_SHIPMENT"),
            Some(("class".into(), 5, 6))
        );
        assert_eq!(
            edges(&analysis),
            [(
                "sap:ERP/CLAS//ACME/BP_SHIPMENT".into(),
                "implements".into(),
                "sap:ERP/BDEF//ACME/R_SHIPMENT".into(),
                2
            )]
        );
        let util = run("erp/zcl_shipment_util.clas.abap", UTIL);
        assert_eq!(
            fact_of(&util, "sap:ERP/CLAS/ZCL_SHIPMENT_UTIL"),
            Some(("class".into(), 8, 12))
        );
        assert_eq!(
            fact_of(&util, "sap:ERP/CLAS/ZCL_SHIPMENT_UTIL#CALCULATE"),
            Some(("method".into(), 9, 11))
        );
    }

    #[test]
    fn chained_declarations_each_name_their_own_handler() {
        let text = "CLASS lhc_x DEFINITION.\n  PRIVATE SECTION.\n    METHODS: a FOR ACTION Shipment~alpha,\n             b FOR ACTION Shipment~beta.\nENDCLASS.\n\
                    CLASS lhc_x IMPLEMENTATION.\n  METHOD a.\n  ENDMETHOD.\n  METHOD b.\n  ENDMETHOD.\nENDCLASS.\n";
        let analysis = run("erp/#acme#x.clas.locals_imp.abap", text);
        assert_eq!(
            fact_of(&analysis, "sap:ERP/CLAS//ACME/X#SHIPMENT~ALPHA"),
            Some(("handler".into(), 7, 8))
        );
        assert_eq!(
            fact_of(&analysis, "sap:ERP/CLAS//ACME/X#SHIPMENT~BETA"),
            Some(("handler".into(), 9, 10))
        );
    }

    #[test]
    fn comments_strings_and_templates_show_only_real_code() {
        let text = "CLASS lhc_c IMPLEMENTATION.\n  METHOD run.\n    \" CALL FUNCTION 'Z_NO'.\n* SELECT * FROM zno.\n    DATA(s) = 'SELECT x FROM zlit'.\n    DATA(t) = |{ zcl_util=>calculate( 1 ) } text|.\n  ENDMETHOD.\nENDCLASS.\n";
        let analysis = run("erp/#acme#c.clas.locals_imp.abap", text);
        assert_eq!(
            edges(&analysis),
            [(
                "sap:ERP/CLAS//ACME/C#LHC_C=>RUN".into(),
                "calls".into(),
                "sap:ERP/CLAS/ZCL_UTIL#CALCULATE".into(),
                6
            )]
        );
        assert!(analysis.gaps.is_empty());
    }

    #[test]
    fn delete_and_modify_of_an_internal_table_write_nothing() {
        let text = "CLASS lhc_i IMPLEMENTATION.\n  METHOD run.\n    DATA itab TYPE STANDARD TABLE OF i.\n    DATA wa TYPE i.\n    DELETE itab.\n    MODIFY itab FROM wa.\n    INSERT INTO TABLE itab FROM wa.\n  ENDMETHOD.\nENDCLASS.\n";
        let analysis = run("erp/#acme#i.clas.locals_imp.abap", text);
        assert!(analysis.edges.is_empty());
        assert!(analysis.gaps.is_empty());
    }

    #[test]
    fn inserts_writes_and_a_dynamic_table_is_a_gap() {
        let text = "CLASS lhc_w IMPLEMENTATION.\n  METHOD run.\n    INSERT zshipment FROM wa.\n    INSERT (lv_name) FROM wa.\n    DELETE FROM zshipment WHERE id = 1.\n  ENDMETHOD.\nENDCLASS.\n";
        let analysis = run("erp/#acme#w.clas.locals_imp.abap", text);
        let writes: Vec<(String, u32)> = edges(&analysis)
            .into_iter()
            .filter(|e| e.1 == "writes")
            .map(|e| (e.2, e.3))
            .collect();
        assert_eq!(
            writes,
            [
                ("sap:ERP/DATA/ZSHIPMENT".into(), 3),
                ("sap:ERP/DATA/ZSHIPMENT".into(), 5)
            ]
        );
        let gaps: Vec<(u32, &str)> = analysis
            .gaps
            .iter()
            .map(|g| (g.start_line, g.reason.as_str()))
            .collect();
        assert_eq!(gaps, [(4, "dynamic table name")]);
    }

    #[test]
    fn a_typed_variable_is_followed_and_an_untyped_one_is_a_gap_once() {
        let text = "CLASS lhc_t IMPLEMENTATION.\n  METHOD run.\n    DATA lo TYPE REF TO zcl_util.\n    lo->calculate( 1 ).\n    mo_other->calc( ).\n    mo_other->calc( ).\n  ENDMETHOD.\nENDCLASS.\n";
        let analysis = run("erp/#acme#t.clas.locals_imp.abap", text);
        assert_eq!(
            edges(&analysis),
            [(
                "sap:ERP/CLAS//ACME/T#LHC_T=>RUN".into(),
                "calls".into(),
                "sap:ERP/CLAS/ZCL_UTIL#CALCULATE".into(),
                4
            )]
        );
        let gaps: Vec<(u32, &str)> = analysis
            .gaps
            .iter()
            .map(|g| (g.start_line, g.reason.as_str()))
            .collect();
        assert_eq!(gaps, [(5, "method call on a variable of unknown type")]);
    }

    #[test]
    fn an_unqualified_call_reaches_a_method_of_the_same_class() {
        let text = "CLASS lhc_u DEFINITION.\n  PRIVATE SECTION.\n    METHODS helper.\nENDCLASS.\n\
                    CLASS lhc_u IMPLEMENTATION.\n  METHOD run.\n    helper( ).\n  ENDMETHOD.\n  METHOD helper.\n  ENDMETHOD.\nENDCLASS.\n";
        let analysis = run("erp/#acme#u.clas.locals_imp.abap", text);
        assert_eq!(
            edges(&analysis),
            [(
                "sap:ERP/CLAS//ACME/U#LHC_U=>RUN".into(),
                "calls".into(),
                "sap:ERP/CLAS//ACME/U#LHC_U=>HELPER".into(),
                7
            )]
        );
    }

    #[test]
    fn both_file_layouts_name_the_same_pool() {
        let abapgit = run("erp/#acme#bp_shipment.clas.locals_imp.abap", LOCALS);
        let file_formats = run("erp/(acme)bp_shipment.clas.locals_imp.abap", LOCALS);
        assert!(fact_of(
            &abapgit,
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT"
        )
        .is_some());
        assert!(fact_of(
            &file_formats,
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT"
        )
        .is_some());
    }

    #[test]
    fn crlf_keeps_the_lines() {
        let text = "CLASS lhc_r IMPLEMENTATION.\r\n  METHOD run.\r\n    CALL FUNCTION 'Z_A'.\r\n  ENDMETHOD.\r\nENDCLASS.\r\n";
        let analysis = run("erp/#acme#r.clas.locals_imp.abap", text);
        assert_eq!(analysis.edges[0].start_line, 3);
    }

    #[test]
    fn unclosed_constructs_name_their_line() {
        let string = analyze(
            "ERP",
            "erp/x.clas.locals_imp.abap",
            "CLASS c IMPLEMENTATION.\n  METHOD m.\n    DATA s TYPE string VALUE 'open.\n",
        );
        assert_eq!(string.unwrap_err(), "line 3: string is not closed");
        let method = analyze(
            "ERP",
            "erp/x.clas.locals_imp.abap",
            "CLASS c IMPLEMENTATION.\n  METHOD m.\n    x = 1.\nENDCLASS.\n",
        );
        assert_eq!(method.unwrap_err(), "line 2: method is not closed");
        let class = analyze(
            "ERP",
            "erp/x.clas.locals_imp.abap",
            "CLASS c IMPLEMENTATION.\n  METHOD m.\n  ENDMETHOD.\n",
        );
        assert_eq!(class.unwrap_err(), "line 1: class is not closed");
    }
}
