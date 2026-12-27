//! ABAP classes, methods and handlers, and what each reads, writes and calls. Shortcuts are
//! marked `ponytail:`. What is not followed is a gap when it could change the answer.

use std::collections::{HashMap, HashSet};

use super::lex::{fail, group_end, Kind, Token};
use super::{base_name, edge, fact, gap, key, object_name};
use crate::graph::Analysis;

/// Classes of the file, by lowercase name.
type Classes = HashMap<String, Class>;

/// Declared names, lowercase, each with its class when it is a reference to one.
type Names = HashMap<String, Option<String>>;

#[derive(Default)]
struct Class {
    public: bool,
    methods: HashMap<String, Method>,
    attributes: Names,
}

#[derive(Default, Clone)]
struct Method {
    /// `alias`, `operation` of the behavior operation this method handles.
    handler: Option<(String, String)>,
    params: Names,
}

/// The method whose body is being read.
struct Scope {
    key: String,
    kind: &'static str,
    name: String,
    start: u32,
    class: String,
    /// Attributes, parameters and variables. The nearest declaration wins.
    names: Names,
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
                let owner = classes.get(&open.name.to_lowercase());
                let method = owner
                    .and_then(|c| c.methods.get(&name.to_lowercase()))
                    .cloned()
                    .unwrap_or_default();
                let mut names = owner.map(|c| c.attributes.clone()).unwrap_or_default();
                names.extend(method.params);
                let method_key = method_key(system, &pool, &open.name, &name, &classes);
                if statement.iter().any(|t| t.word("DATABASE")) {
                    out.gaps.push(gap(
                        statement[0].line,
                        "database procedures are not followed",
                    ));
                    // Everything it reads from the dictionary is listed after USING.
                    let using = statement.iter().position(|t| t.word("USING"));
                    for at in using.map_or(0..0, |using| using + 1..statement.len()) {
                        if let Some(used) = word(statement, at) {
                            let part = word_punct(statement, at + 1, "=>")
                                || word_punct(statement, at - 1, "=>");
                            if !part {
                                let target = key(system, "DATA", &used.text);
                                out.edges
                                    .push(edge(&method_key, "reads", target, used.line));
                            }
                        }
                    }
                }
                let kind = if method.handler.is_some() {
                    "handler"
                } else {
                    "method"
                };
                scope = Some(Scope {
                    key: method_key,
                    kind,
                    name,
                    start: statement[0].line,
                    class: open.name.clone(),
                    names,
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
    /// Depth of templates inside templates.
    depth: u32,
    /// Where the current statement starts in `out`.
    statement: usize,
    out: Vec<Token>,
}

const MAX_TEMPLATE_DEPTH: u32 = 50;

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut lexer = Lexer {
        chars: &chars,
        at: 0,
        line: 1,
        depth: 0,
        statement: 0,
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
        if len == 2 && c == '#' {
            // A pragma such as `##NO_TEXT` is not code.
            self.out.pop();
            while self
                .peek(0)
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                self.at += 1;
            }
        } else if c == '.' && self.depth == 0 {
            self.end_statement();
        }
    }

    /// Skips code of another language, which has its own comments and strings: the body of a
    /// database procedure and native SQL.
    fn end_statement(&mut self) {
        let statement = &self.out[self.statement..];
        self.statement = self.out.len();
        let end = if word_at(statement, 0, "METHOD") && word_at(statement, 3, "DATABASE") {
            "endmethod"
        } else if word_at(statement, 0, "EXEC") && word_at(statement, 1, "SQL") {
            "endexec"
        } else {
            return;
        };
        while self.at < self.chars.len() {
            let line: String = self.chars[self.at..]
                .iter()
                .take_while(|c| **c != '\n')
                .collect();
            if line.trim_start().to_lowercase().starts_with(end) {
                return;
            }
            self.at += line.chars().count();
            if self.at < self.chars.len() {
                self.at += 1;
                self.line += 1;
            }
        }
    }

    /// `|text {expression} text|`: the text is skipped, the expressions are lexed.
    fn template(&mut self) -> Result<(), String> {
        let start = self.line;
        if self.depth == MAX_TEMPLATE_DEPTH {
            return Err(fail(start, "templates are nested too deeply"));
        }
        self.depth += 1;
        self.at += 1;
        loop {
            match self.peek(0) {
                None => return Err(fail(start, "template is not closed")),
                Some('|') => {
                    self.at += 1;
                    self.depth -= 1;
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
            if statement.iter().any(|t| {
                t.word("DEFERRED")
                    || t.word("LOAD")
                    || t.word("FRIENDS") && word_at(statement, 3, "LOCAL")
            }) {
                continue;
            }
            // `CREATE PUBLIC` says who may create objects, not that the class is global.
            let public = statement
                .windows(2)
                .any(|w| w[1].word("PUBLIC") && !w[0].word("CREATE"));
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
                    ..Class::default()
                },
            );
            current = Some(name.text.to_lowercase());
        } else if head == "ENDCLASS" {
            current = None;
        } else if head == "DATA" || head == "CLASS-DATA" {
            if let Some(class) = current.as_ref().and_then(|lower| classes.get_mut(lower)) {
                class.attributes.extend(names_of(statement));
            }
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
    Method {
        handler,
        params: names_of(statement),
    }
}

/// The names a declaration types, `NAME TYPE ...`, and `NAME` right after its keyword.
fn names_of(statement: &[Token]) -> Names {
    let mut names = Names::new();
    if statement[0].word("DATA") || statement[0].word("CLASS-DATA") {
        if let Some(name) = word(statement, 1) {
            names.insert(name.text.to_lowercase(), None);
        }
    }
    for at in 1..statement.len() {
        if !(statement[at].word("TYPE") || statement[at].word("LIKE")) {
            continue;
        }
        // `VALUE(name) TYPE` and `name TYPE`.
        let name = if statement[at - 1].punct(")") {
            at.checked_sub(2).and_then(|at| word(statement, at))
        } else {
            word(statement, at - 1)
        };
        let Some(name) = name else {
            continue;
        };
        let reference = word_at(statement, at + 1, "REF") && word_at(statement, at + 2, "TO");
        let class = word(statement, at + 3)
            .filter(|_| reference && !word_punct(statement, at + 4, "=>"))
            .map(|class| class.text.to_lowercase());
        names.insert(name.text.to_lowercase(), class);
    }
    names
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
        // A class that is not in this file and starts with L, as in `lcl_`, is a local class of the
        // pool's other files. If it is not there, the target stays unresolved.
        None if class.to_lowercase().starts_with('l') => {
            key(system, "CLAS", &format!("{pool}#{class}=>{method}"))
        }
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
    let select = statement.iter().position(|t| t.word("SELECT"));

    // Writes by the statement's first word. `DELETE itab` and `MODIFY itab FROM wa` on an internal
    // table write nothing, so declared names are skipped.
    let written = match first.as_str() {
        "INSERT" if word_at(statement, 1, "INTO") => statement.get(2),
        "INSERT" if word(statement, 1).is_some() && word_at(statement, 2, "FROM") => {
            statement.get(1)
        }
        "INSERT" if word_punct(statement, 1, "(") => statement.get(1),
        "UPDATE" => statement.get(1),
        // These three delete a data cluster, not rows.
        "DELETE" if word_at(statement, 1, "FROM") => statement
            .get(2)
            .filter(|t| !["DATABASE", "MEMORY", "SHARED"].iter().any(|w| t.word(w))),
        "MODIFY" if !word_at(statement, 1, "ENTITIES") && word_at(statement, 2, "FROM") => {
            statement.get(1)
        }
        _ => None,
    };
    if let Some(target) = written.filter(|t| t.punct("(")) {
        out.gaps.push(gap(target.line, "dynamic table name"));
    }
    if let Some(target) = written.filter(|t| {
        t.is_word() && !t.word("TABLE") && !scope.names.contains_key(&t.text.to_lowercase())
    }) {
        out.edges.push(edge(
            &caller,
            "writes",
            key(system, "DATA", &target.text),
            target.line,
        ));
    }
    if first == "EXEC" {
        out.gaps
            .push(gap(statement[0].line, "native SQL is not followed"));
    }
    // Entity manipulation language: READ and MODIFY ENTITIES OF name or ENTITY name, and EXECUTE
    // in an ENTITY part.
    if first == "READ" || first == "MODIFY" {
        let named = if word_at(statement, 1, "ENTITIES") && word_at(statement, 2, "OF") {
            word(statement, 3)
        } else if word_at(statement, 1, "ENTITY") {
            word(statement, 2)
        } else {
            None
        };
        if let Some(root) = named {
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
    let mut entity: Option<&Token> = None;
    let mut created: Option<usize> = None;
    for at in 0..statement.len() {
        let token = &statement[at];
        if let Some(root) = root {
            if token.word("ENTITY") {
                entity = word(statement, at + 1);
            }
            if let (true, Some(alias), Some(operation)) =
                (token.word("EXECUTE"), entity, word(statement, at + 1))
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
                Some(name)
                    if name.kind == Kind::Str && word_at(statement, at + 3, "DESTINATION") =>
                {
                    out.gaps.push(gap(name.line, "remote function call"));
                }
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
        if select.is_some_and(|select| select < at) && (token.word("FROM") || token.word("JOIN")) {
            // `(name)` is dynamic; `( name AS ... JOIN` is a joined source in parentheses.
            let mut from = at + 1;
            while word_punct(statement, from, "(") && !word_punct(statement, from + 2, ")") {
                from += 1;
            }
            match statement.get(from) {
                Some(target) if target.punct("(") => {
                    out.gaps.push(gap(target.line, "dynamic table name"))
                }
                Some(target)
                    if target.is_word()
                        && !scope.names.contains_key(&target.text.to_lowercase()) =>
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
                let before = |words: &[&str]| {
                    at > 0 && words.iter().any(|word| statement[at - 1].word(word))
                };
                let call = word_punct(statement, at + 3, "(") || before(&["METHOD"]);
                // `VALUE class=>type( )` constructs a type, and `class=>constant-field` is no method.
                let constructs = before(&[
                    "NEW",
                    "VALUE",
                    "CONV",
                    "CORRESPONDING",
                    "CAST",
                    "COND",
                    "SWITCH",
                    "EXACT",
                    "REDUCE",
                    "REF",
                    "FILTER",
                ]);
                if call && !constructs && !method.text.contains('-') {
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
                    created = Some(close);
                    if let Some(method) = word(statement, close + 1) {
                        let target = method_key(system, pool, &class.text, &method.text, classes);
                        out.edges.push(edge(&caller, "calls", target, method.line));
                    }
                }
            }
        }
        // call( )->method( and rows[ 1 ]->method( : the class is not known here
        if (token.punct(")") || token.punct("]"))
            && word_punct(statement, at + 1, "->")
            && word(statement, at + 2).is_some()
            && word_punct(statement, at + 3, "(")
            && created != Some(at + 1)
            && scope.reported.insert(")".into())
        {
            out.gaps.push(gap(
                token.line,
                "method call on the result of an expression",
            ));
        }
        // ->( : a method chosen at run time
        if token.punct("->") && word_punct(statement, at + 1, "(") {
            out.gaps.push(gap(token.line, "dynamic method name"));
        }
        // variable->method( and me->method(
        if let (Some(var), true) = (word(statement, at), word_punct(statement, at + 1, "->")) {
            let call =
                word_punct(statement, at + 3, "(") || (at > 0 && statement[at - 1].word("METHOD"));
            if let (Some(method), true) = (word(statement, at + 2), call) {
                let lower = var.text.to_lowercase();
                // `me->attribute->` is the own attribute; any other `x->attribute->` is not.
                let foreign = at > 0
                    && (statement[at - 1].punct("=>")
                        || (statement[at - 1].punct("->")
                            && !word_at(statement, at.wrapping_sub(2), "ME")));
                let class = if foreign {
                    None
                } else if lower == "me" {
                    Some(scope.class.clone())
                } else {
                    scope.names.get(&lower).cloned().flatten()
                };
                if let Some(class) = class {
                    let target = method_key(system, pool, &class, &method.text, classes);
                    out.edges.push(edge(&caller, "calls", target, method.line));
                } else if scope.reported.insert(lower) {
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
            let call =
                word_punct(statement, at + 1, "(") || (at > 0 && statement[at - 1].word("METHOD"));
            if own && !qualified && call {
                let target = method_key(system, pool, &scope.class, &method.text, classes);
                out.edges.push(edge(&caller, "calls", target, method.line));
            }
        }
    }
}

/// Names declared in the statement, and the classes of variables typed by it.
fn note_declarations(statement: &[Token], scope: &mut Scope) {
    if ["DATA", "CONSTANTS", "STATICS"]
        .iter()
        .any(|word| statement[0].word(word))
    {
        scope.names.extend(names_of(statement));
    }
    for (at, token) in statement.iter().enumerate() {
        let inline =
            (token.word("DATA") || token.word("FINAL")) && word_punct(statement, at + 1, "(");
        if let (true, Some(name)) = (inline, word(statement, at + 2)) {
            scope.names.insert(name.text.to_lowercase(), None);
        }
    }
    for at in 1..statement.len() {
        if !(statement[at].punct("=") && word_at(statement, at + 1, "NEW")) {
            continue;
        }
        // `DATA(name) = NEW class( )` and `name = NEW class( )`.
        let var = if statement[at - 1].punct(")") {
            at.checked_sub(2).and_then(|at| word(statement, at))
        } else {
            word(statement, at - 1)
        };
        if let (Some(var), Some(class)) = (var, word(statement, at + 2)) {
            // A declared type stays: another branch may assign another class.
            scope
                .names
                .entry(var.text.to_lowercase())
                .or_default()
                .get_or_insert(class.text.to_lowercase());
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

    /// `(kind, target after the system, line)` of each edge, for a method body in class `lhc_z`.
    fn body(body: &str) -> (Vec<Hit>, Vec<(u32, String)>) {
        let text = format!(
            "CLASS lhc_z DEFINITION.\n  PRIVATE SECTION.\n    DATA: mt_rows TYPE TABLE OF i, mo_util TYPE REF TO zcl_util.\n    METHODS run IMPORTING a TYPE i io_b TYPE REF TO zcl_b.\n    METHODS helper.\nENDCLASS.\nCLASS lhc_z IMPLEMENTATION.\n  METHOD run.\n{body}\n  ENDMETHOD.\nENDCLASS.\n"
        );
        let analysis = run("erp/zp.clas.locals_imp.abap", &text);
        let edges = analysis
            .edges
            .into_iter()
            .map(|e| {
                (
                    e.kind,
                    e.target_key.replace("sap:ERP/", ""),
                    e.start_line - 8,
                )
            })
            .collect();
        let gaps = analysis
            .gaps
            .into_iter()
            .map(|g| (g.start_line - 8, g.reason))
            .collect();
        (edges, gaps)
    }

    type Hit = (String, String, u32);

    fn hit(kind: &str, target: &str, line: u32) -> Hit {
        (kind.into(), target.into(), line)
    }

    #[test]
    fn attributes_and_parameters_have_types_and_are_not_tables() {
        let (edges, gaps) = body(
            "mo_util->one( ).\nme->mo_util->one( ).\nio_b->two( ).\nMODIFY mt_rows FROM a.\nCALL METHOD mo_util->three EXPORTING x = 1.\nCALL METHOD helper.",
        );
        assert_eq!(
            edges,
            [
                hit("calls", "CLAS/ZCL_UTIL#ONE", 1),
                hit("calls", "CLAS/ZCL_UTIL#ONE", 2),
                hit("calls", "CLAS/ZCL_B#TWO", 3),
                hit("calls", "CLAS/ZCL_UTIL#THREE", 5),
                hit("calls", "CLAS/ZP#LHC_Z=>HELPER", 6),
            ]
        );
        assert_eq!(gaps, []);
    }

    #[test]
    fn a_declared_type_is_kept_when_a_subclass_is_assigned() {
        let (edges, _) = body(
            "DATA lo TYPE REF TO zcl_base.\nIF a = 1. lo = NEW zcl_x( ). ELSE. lo = NEW zcl_y( ). ENDIF.\nlo->go( ).",
        );
        assert_eq!(edges, [hit("calls", "CLAS/ZCL_BASE#GO", 3)]);
    }

    #[test]
    fn select_sources_in_every_position() {
        let (edges, gaps) = body(
            "SELECT * FROM ( zt1 AS a INNER JOIN zt2 AS b ON a~x = b~x ) INTO TABLE @DATA(l1).\nSELECT * FROM (a) INTO TABLE @DATA(l2).\nDELETE FROM zt3 WHERE x IN ( SELECT x FROM zt4 ).\nDELETE FROM MEMORY ID 'X'.\nDELETE FROM DATABASE indx(xy) ID 'X'.",
        );
        assert_eq!(
            edges,
            [
                hit("reads", "DATA/ZT1", 1),
                hit("reads", "DATA/ZT2", 1),
                hit("writes", "DATA/ZT3", 3),
                hit("reads", "DATA/ZT4", 3),
            ]
        );
        assert_eq!(gaps, [(2, "dynamic table name".to_string())]);
    }

    #[test]
    fn each_execute_names_its_entity() {
        let (edges, _) = body(
            "MODIFY ENTITIES OF zr IN LOCAL MODE\nENTITY One UPDATE FIELDS ( x ) WITH y EXECUTE a1 FROM k EXECUTE a2 FROM k\nENTITY Two EXECUTE b1 FROM k.\nREAD ENTITY zr FIELDS ( x ) WITH k RESULT DATA(r).",
        );
        assert_eq!(
            edges,
            [
                hit("writes", "DATA/ZR", 1),
                hit("calls", "BDEF/ZR#ONE~A1", 2),
                hit("calls", "BDEF/ZR#ONE~A2", 2),
                hit("calls", "BDEF/ZR#TWO~B1", 3),
                hit("reads", "DATA/ZR", 4),
            ]
        );
    }

    #[test]
    fn calls_that_leave_the_system_or_an_expression_are_gaps() {
        let (edges, gaps) = body(
            "CALL FUNCTION 'Z_FAR' DESTINATION a.\nzcl_f=>get( )->go( ).\nNEW zcl_n( )->go( ).",
        );
        assert_eq!(
            edges,
            [
                hit("calls", "CLAS/ZCL_F#GET", 2),
                hit("calls", "CLAS/ZCL_N#GO", 3),
            ]
        );
        assert_eq!(
            gaps,
            [
                (1, "remote function call".to_string()),
                (2, "method call on the result of an expression".to_string()),
            ]
        );
    }

    #[test]
    fn database_procedures_and_native_sql_do_not_break_the_file() {
        let text = "CLASS zcl_a DEFINITION PUBLIC.\n  PUBLIC SECTION.\n    METHODS m.\n    METHODS n.\nENDCLASS.\nCLASS zcl_a IMPLEMENTATION.\n  METHOD m BY DATABASE PROCEDURE FOR HDB LANGUAGE SQLSCRIPT USING zt1 zcl_b=>f.\n    -- don't stop\n    x = select * from \"y\";\n  endmethod.\n  METHOD n.\n    EXEC SQL.\n      select a from b -- don't\n    ENDEXEC.\n    zcl_c=>go( ).\n  ENDMETHOD.\nENDCLASS.\n";
        let analysis = run("erp/zcl_a.clas.abap", text);
        assert_eq!(
            edges(&analysis)
                .into_iter()
                .map(|e| (e.0, e.1, e.2, e.3))
                .collect::<Vec<_>>(),
            [
                (
                    "sap:ERP/CLAS/ZCL_A#M".into(),
                    "reads".into(),
                    "sap:ERP/DATA/ZT1".into(),
                    7
                ),
                (
                    "sap:ERP/CLAS/ZCL_A#N".into(),
                    "calls".into(),
                    "sap:ERP/CLAS/ZCL_C#GO".into(),
                    15
                ),
            ]
        );
        assert_eq!(
            fact_of(&analysis, "sap:ERP/CLAS/ZCL_A#M"),
            Some(("method".into(), 7, 10))
        );
        let gaps: Vec<u32> = analysis.gaps.iter().map(|g| g.start_line).collect();
        assert_eq!(gaps, [7, 12]);
    }

    #[test]
    fn pragmas_are_not_names() {
        let (edges, gaps) =
            body("zcl_c=>go( ) ##NO_TEXT.\nSELECT * FROM zt ##DB_FEATURE INTO TABLE @DATA(x).");
        assert_eq!(
            edges,
            [hit("calls", "CLAS/ZCL_C#GO", 1), hit("reads", "DATA/ZT", 2)]
        );
        assert_eq!(gaps, []);
    }

    #[test]
    fn endless_templates_are_an_error() {
        let error = analyze("ERP", "x.clas.abap", &"|{".repeat(200_000)).unwrap_err();
        assert!(error.contains("nested too deeply"), "{error}");
    }

    #[test]
    fn a_local_class_is_not_the_pool_whatever_its_definition_says() {
        let text = "CLASS zcl_p DEFINITION LOCAL FRIENDS lcl_a.\nCLASS lcl_a DEFINITION FINAL CREATE PUBLIC.\n  PUBLIC SECTION.\n    METHODS m.\nENDCLASS.\nCLASS lcl_a IMPLEMENTATION.\n  METHOD m.\n    zcl_p=>go( ).\n    lcl_other=>go( ).\n  ENDMETHOD.\nENDCLASS.\n";
        let analysis = run("erp/zcl_p.clas.locals_imp.abap", text);
        assert_eq!(analysis.facts.len(), 1);
        assert_eq!(analysis.facts[0].key, "sap:ERP/CLAS/ZCL_P#LCL_A=>M");
        let targets: Vec<&str> = analysis.edges.iter().map(|e| &*e.target_key).collect();
        assert_eq!(
            targets,
            ["sap:ERP/CLAS/ZCL_P#GO", "sap:ERP/CLAS/ZCL_P#LCL_OTHER=>GO"]
        );
    }

    #[test]
    fn constructed_types_and_constants_are_not_calls() {
        let (edges, _) = body(
            "x = VALUE zif_t=>tt_rows( ( a = 1 ) ).\nx = CONV zif_t=>code( 1 ).\nx = VALUE #( a = zif_t=>mk-on ( b = 1 ) ).",
        );
        assert_eq!(edges, []);
    }
}
