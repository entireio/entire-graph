use super::*;

// Preserve byte positions for literal script paths while hiding strings,
// comments and multiline text from declaration and call scanners.
fn lines(src: &str, godot: bool, out: &mut Scan) -> Vec<String> {
    let mut result = Vec::new();
    let mut block = "";
    let mut depth = 0i32;
    for (i, line) in src.lines().enumerate() {
        let mut code = line.as_bytes().to_owned();
        let mut pos = 0;
        while pos < code.len() {
            let rest = &line[pos..];
            if !block.is_empty() {
                let end = rest.find(block).map(|n| n + block.len());
                let stop = pos + end.unwrap_or(rest.len());
                code[pos..stop].fill(b' ');
                pos = stop;
                if end.is_some() {
                    block = ""
                }
            } else if godot && rest.starts_with('#') || !godot && rest.starts_with("//") {
                code.truncate(pos);
                break;
            } else if let Some((open, close)) = [
                ("/*", "*/"),
                ("{\"", "\"}"),
                ("\"\"\"", "\"\"\""),
                ("'''", "'''"),
            ]
            .into_iter()
            .find(|(start, _)| godot == (start.len() == 3) && rest.starts_with(start))
            {
                code[pos..pos + open.len()].fill(b' ');
                block = close;
                pos += open.len();
            } else if matches!(code[pos], b'"' | b'\'') {
                let start = pos;
                pos += 1;
                while pos < code.len() && code[pos] != code[start] {
                    pos += if code[pos] == b'\\' { 2 } else { 1 };
                }
                if pos >= code.len() {
                    out.error = Some(format!("unterminated string at line {}", i + 1));
                    break;
                }
                code[start + 1..pos].fill(b' ');
                pos += 1;
            } else {
                match code[pos] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                let Some(ch) = rest.chars().next() else {
                    break;
                };
                pos += ch.len_utf8()
            }
        }
        result.push(
            String::from_utf8(code).unwrap_or_else(|error| " ".repeat(error.as_bytes().len())),
        );
    }
    if !block.is_empty() {
        out.error = Some("unterminated string or block comment".into())
    } else if depth != 0 {
        out.error = Some("unbalanced parentheses".into())
    }
    result
}

// DreamMaker procs call by name or through one receiver.
fn calls(code: &str, caller: usize, line: usize, out: &mut Scan) {
    for m in re!(r"\b((?:[\w]+\.)?[\w]+)\s*\(").captures_iter(code) {
        if !matches!(
            &m[1],
            "if" | "for" | "while" | "switch" | "load" | "preload" | "return"
        ) {
            out.call(caller, &m[1], line);
        }
    }
}

// GDScript lines are read as tokens of the masked text, where a string
// keeps its quotes around blanks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Name,
    Number,
    Text,
    Dot,
    Dollar,
    Percent,
    Slash,
    Open(u8),
    Close(u8),
    Comma,
    Semicolon,
    Colon,
    Walrus,
    Assign,
    // `+=`, `/=` and the other compound assignments.
    Update,
    Operator,
}

#[derive(Clone, Copy, Debug)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
}

// Tests count the tokens made and read, to show that reading a line makes
// and reads tokens in proportion to its length.

fn step() {
    #[cfg(test)]
    STEPS.with(|s| s.set(s.get() + 1));
}

fn tokens(code: &str, from: usize) -> Vec<Token> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut pos = from;
    while let Some(ch) = code.get(pos..).and_then(|rest| rest.chars().next()) {
        step();
        let start = pos;
        let next = bytes.get(pos + 1).copied();
        let (kind, len) = if ch.is_whitespace() {
            pos += ch.len_utf8();
            continue;
        } else if ch.is_alphabetic() || ch == '_' {
            let len = code[pos..]
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(code.len() - pos);
            (Kind::Name, len)
        } else if ch.is_ascii_digit() {
            let mut end = pos;
            while let Some(&b) = bytes.get(end) {
                let decimal = b == b'.' && bytes.get(end + 1).is_some_and(u8::is_ascii_digit);
                if !(b.is_ascii_alphanumeric() || b == b'_' || decimal) {
                    break;
                }
                end += 1;
            }
            (Kind::Number, end - pos)
        } else if matches!(ch, '"' | '\'') {
            let len = code[pos + 1..]
                .find(ch)
                .map_or(code.len() - pos, |close| close + 2);
            (Kind::Text, len)
        } else {
            let three = code.get(pos..pos + 3).unwrap_or_default();
            let two = code.get(pos..pos + 2).unwrap_or_default();
            if matches!(three, "**=" | "<<=" | ">>=") {
                (Kind::Update, 3)
            } else if matches!(two, "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=") {
                (Kind::Update, 2)
            } else if two == ":=" {
                (Kind::Walrus, 2)
            } else if matches!(
                two,
                "==" | "!=" | "<=" | ">=" | "**" | "<<" | ">>" | "->" | "&&" | "||"
            ) {
                (Kind::Operator, 2)
            } else {
                let kind = match ch {
                    '.' => Kind::Dot,
                    '$' => Kind::Dollar,
                    '%' => Kind::Percent,
                    '/' => Kind::Slash,
                    '(' | '[' | '{' => Kind::Open(ch as u8),
                    ')' | ']' | '}' => Kind::Close(ch as u8),
                    ',' => Kind::Comma,
                    ';' => Kind::Semicolon,
                    ':' => Kind::Colon,
                    '=' if next != Some(b'=') => Kind::Assign,
                    _ => Kind::Operator,
                };
                (kind, ch.len_utf8())
            }
        };
        pos += len;
        out.push(Token {
            kind,
            start,
            end: pos,
        });
    }
    out
}

// A logical line: a line with the lines that continue its open brackets,
// joined by a space. The masked text is padded to the raw length, so both
// texts keep the same byte positions.
struct Logical {
    raw: String,
    masked: String,
    // Where each line starts in the joined texts.
    starts: Vec<usize>,
    tokens: Vec<Token>,
    // The token that closes each opening bracket, or opens each closing
    // one, found once so that no walk rescans a bracket.
    pairs: Vec<Option<usize>>,
}

impl Logical {
    fn new(raw: String, masked: String, starts: Vec<usize>, tokens: Vec<Token>) -> Self {
        let mut pairs = vec![None; tokens.len()];
        let mut open = Vec::new();
        for (k, t) in tokens.iter().enumerate() {
            match t.kind {
                Kind::Open(_) => open.push(k),
                Kind::Close(_) => {
                    if let Some(o) = open.pop() {
                        pairs[o] = Some(k);
                        pairs[k] = Some(o);
                    }
                }
                _ => {}
            }
        }
        Logical {
            raw,
            masked,
            starts,
            tokens,
            pairs,
        }
    }
}

// Tokens start at `from` on the first line, after a signature that closes
// there. Each line is tokenized once, from its own start.
fn logical(raws: &[&str], code: &[String], line: usize, from: usize) -> Logical {
    let (mut raw_text, mut masked_text) = (String::new(), String::new());
    let (mut starts, mut all) = (Vec::new(), Vec::new());
    let mut depth = 0i32;
    for (raw, masked) in raws[line..].iter().zip(&code[line..]).take(64) {
        if !starts.is_empty() {
            raw_text.push(' ');
            masked_text.push(' ');
        }
        let start = raw_text.len();
        starts.push(start);
        raw_text.push_str(raw);
        masked_text.push_str(masked);
        let padding = raw.len().saturating_sub(masked.len());
        masked_text.extend(std::iter::repeat_n(' ', padding));
        let skip = if start == 0 { from } else { start };
        for t in tokens(&masked_text, skip) {
            match t.kind {
                Kind::Open(_) => depth += 1,
                Kind::Close(_) => depth -= 1,
                _ => {}
            }
            all.push(t);
        }
        if depth <= 0 {
            break;
        }
    }
    Logical::new(raw_text, masked_text, starts, all)
}

// A parameter, local, loop variable, constant or class member.
struct Record {
    // A function's variable is in effect in lines indented this far.
    indent: usize,
    name: String,
    // A script preloaded into a function's variable by its initializer.
    import: Option<usize>,
    // The declared class, or the class of a `Class.new()` initializer.
    class: Option<String>,
    // Whether the class is declared, which fixes it whatever is assigned.
    typed: bool,
    // The function's variable the class's leading name finds where this
    // one is declared.
    lead: Option<usize>,
    // How often the name is written in its scope besides its declaration,
    // before or after any use.
    writes: usize,
}

impl Record {
    fn new(indent: usize, name: &str, class: Option<String>, typed: bool) -> Self {
        Record {
            indent,
            name: name.to_owned(),
            import: None,
            class,
            typed,
            lead: None,
            writes: 0,
        }
    }
}

// What a call's or connection's receiver is, decided once its whole scope
// has been read.
enum Holder {
    Local(usize),
    // A member of a class, by class and name, which may be declared later.
    Member(usize, String),
    // A class written where it is built, `A(.B)*.new()`, with the function's
    // variable its leading name finds there.
    Built(String, Option<usize>),
    // A function's variable that preloads a script, called as `S.m()`.
    Script(usize),
}

#[derive(Clone, Copy)]
enum Otherwise {
    Drop,
    Keep,
}

enum Slot {
    Call(usize),
    Connection(usize),
}

// A call or connection whose receiver's class is known once every write
// in the variable's scope has been read.
struct Pending {
    slot: Slot,
    holder: Holder,
    unheld: Otherwise,
    missing: Otherwise,
}

#[derive(Default)]
struct Vars {
    records: Vec<Record>,
    // The function's records in effect, innermost last.
    visible: Vec<usize>,
    members: HashMap<(usize, String), usize>,
    // Members, by class and name, written anywhere in their class besides
    // their declaration.
    written: HashSet<(usize, String)>,
    pending: Vec<Pending>,
    // Current-object dispatch, by reference slot, class and invoking method.
    dispatch: Vec<(usize, usize, &'static str)>,
    // The function's open `match` headers, innermost last.
    matches: Vec<Open>,
    // Whether the last line read ends with a `\` that continues it.
    continues: bool,
    // Whether a lambda read last has its body on the lines under it.
    opened: bool,
}

// A `match <expr>:` header whose arms are the lines under it.
struct Open {
    // How far the header's line is indented.
    column: usize,
    // The header line's leading whitespace; None where its arms cannot be
    // told apart from the lines of their bodies.
    margin: Option<String>,
    // The leading whitespace of its arms, set by the first line under it.
    arms: Option<String>,
}

// Whitespace of one kind of character only.
fn uniform(margin: &str) -> bool {
    margin.bytes().all(|c| Some(c) == margin.bytes().next())
}

impl Vars {
    // Whether a function line indented by `margin` is an arm of the
    // innermost open `match`: the first statement level under its header,
    // one step deeper. None where that cannot be told.
    fn arm(&mut self, margin: &str) -> Option<bool> {
        while self
            .matches
            .last()
            .is_some_and(|m| m.column >= margin.len())
        {
            self.matches.pop();
        }
        let Some(open) = self.matches.last_mut() else {
            return Some(false);
        };
        let header = open.margin.as_deref()?;
        if let Some(arms) = &open.arms {
            return match margin.strip_prefix(arms.as_str()) {
                Some("") => Some(true),
                Some(_) if uniform(margin) => Some(false),
                _ => None,
            };
        }
        // Tabs and spaces mixed leave the step unknown.
        match margin.strip_prefix(header) {
            Some(step) if uniform(margin) && !step.is_empty() => {
                open.arms = Some(margin.to_owned());
                Some(true)
            }
            _ => {
                open.margin = None;
                None
            }
        }
    }

    // Declares a function's variable; its class is what the class's name
    // means here.
    fn declare(&mut self, mut record: Record) {
        record.lead = record.class.as_deref().and_then(|c| self.lead(c));
        self.visible.push(self.records.len());
        self.records.push(record);
    }

    // The innermost record of a name; the first one decides.
    fn find(&self, name: &str) -> Option<usize> {
        self.visible
            .iter()
            .rev()
            .copied()
            .find(|&i| self.records[i].name == name)
    }

    // The innermost variable the leading name `A` of a class written
    // `A(.B)*` finds where it is written. A name no variable finds is left
    // to the resolver, which reads the members that hide it.
    fn lead(&self, name: &str) -> Option<usize> {
        self.find(name.split('.').next().unwrap_or_default())
    }

    // Counts a write to a bare name or `self.name`: an assignment, a
    // compound assignment, or a loop or pattern variable of the name.
    fn write(&mut self, class: usize, target: Target) {
        match target {
            Target::Name(name) => match self.find(&name) {
                Some(i) => self.records[i].writes += 1,
                None => {
                    self.written.insert((class, name));
                }
            },
            Target::Own(name) => {
                self.written.insert((class, name));
            }
        }
    }

    // The one rule every inferred fact goes through: a variable carries a
    // class, a preloaded script or any other fact inferred from its
    // initializer only if nothing but its declaration writes it anywhere
    // in its scope. Asked once the scope has been read.
    fn single_assignment(&self, holder: &Holder) -> bool {
        match holder {
            Holder::Local(i) | Holder::Script(i) => self.records[*i].writes == 0,
            Holder::Member(class, name) => !self.written.contains(&(*class, name.clone())),
            Holder::Built(..) => true,
        }
    }

    // The script a function's variable preloads, if it is assigned once.
    fn import(&self, i: usize) -> Option<usize> {
        self.records[i]
            .import
            .filter(|_| self.single_assignment(&Holder::Local(i)))
    }

    // The script a class written `name` names, whose leading name found the
    // variable `lead`: a variable that preloads a script names that
    // script's class when the class is the variable itself; any other
    // variable, or one written more than once, hides every class it
    // starts. Err where it is hidden.
    fn denote(&self, name: &str, lead: Option<usize>) -> Result<Option<usize>, ()> {
        let Some(j) = lead else {
            return Ok(None);
        };
        match self.import(j) {
            Some(script) if self.records[j].name == name => Ok(Some(script)),
            _ => Err(()),
        }
    }

    // The class a receiver holds and the script that names it; Err(true)
    // where it holds none known, Err(false) where no member of its name
    // exists.
    fn held(&self, holder: &Holder) -> Result<(Option<String>, Option<usize>), bool> {
        let record = match holder {
            Holder::Built(name, lead) => {
                let binding = self.denote(name, *lead).map_err(|_| true)?;
                return Ok((Some(name.clone()), binding));
            }
            Holder::Script(i) => return self.import(*i).map(|s| (None, Some(s))).ok_or(true),
            Holder::Local(i) => &self.records[*i],
            Holder::Member(class, name) => match self.members.get(&(*class, name.clone())) {
                Some(&i) => &self.records[i],
                None => return Err(false),
            },
        };
        let class = record
            .class
            .as_ref()
            .filter(|_| record.typed || self.single_assignment(holder))
            .ok_or(true)?;
        let binding = self.denote(class, record.lead).map_err(|_| true)?;
        Ok((Some(class.clone()), binding))
    }
}

// The target of an assignment or the receiver of a connection.
enum Target {
    // A bare name: the innermost variable, else a member.
    Name(String),
    // `self.name`, always the member.
    Own(String),
}

// The one reader of a target: a bare name or `self.name`.
fn target(names: &[&str]) -> Option<Target> {
    match names {
        [name] if *name != "self" => Some(Target::Name((*name).to_owned())),
        ["self", name] => Some(Target::Own((*name).to_owned())),
        _ => None,
    }
}

// How deeply lambdas nest on one logical line, as classes nest in a file.
// The rest of a line past it gives nothing and the file reports it.
const NESTING: usize = 64;

// Keywords that end no operand, so a `%` after one starts a node path.
const KEYWORDS: &[&str] = &[
    "and", "or", "not", "in", "is", "as", "return", "if", "elif", "else", "while", "for", "match",
    "when", "await", "var", "const",
];

// The function a line belongs to, its class, and the scripts its preload
// scan bound to function variables.
type Owner<'t> = (usize, usize, &'t [(usize, usize)]);

// One logical line of a function body or class, read as tokens.
struct Body<'t> {
    text: &'t Logical,
    // The number of its first line.
    line: usize,
    caller: usize,
    class: usize,
    // Scripts the line's preload scan bound to function variables, by the
    // position of the path on the line.
    imports: &'t [(usize, usize)],
    // The lambdas open around the token being read.
    depth: std::cell::Cell<usize>,
    // Set once lambdas nest past the limit: the rest of the line is skipped.
    spent: std::cell::Cell<bool>,
    // Set once a lambda's body opens a `match`: its arms are not told apart.
    matched: std::cell::Cell<bool>,
}

impl<'t> Body<'t> {
    fn new(text: &'t Logical, line: usize, (caller, class, imports): Owner<'t>) -> Self {
        Body {
            text,
            line,
            caller,
            class,
            imports,
            depth: Default::default(),
            spent: Default::default(),
            matched: Default::default(),
        }
    }

    fn token(&self, k: usize) -> Option<Token> {
        step();
        self.text.tokens.get(k).copied()
    }

    fn is(&self, k: usize, kind: Kind) -> bool {
        self.token(k).is_some_and(|t| t.kind == kind)
    }

    fn word(&self, k: usize) -> Option<&str> {
        let t = self.token(k).filter(|t| t.kind == Kind::Name)?;
        self.text.masked.get(t.start..t.end)
    }

    fn line_of(&self, pos: usize) -> usize {
        self.line + self.text.starts.partition_point(|&s| s <= pos) - 1
    }

    // How far the line of token `k` is indented, when `k` starts a line
    // after the first.
    fn column(&self, k: usize) -> Option<usize> {
        let start = self.token(k)?.start;
        let line = self.text.starts.partition_point(|&s| s <= start) - 1;
        let from = *self.text.starts.get(line).filter(|_| line > 0)?;
        let before = self.text.masked.get(from..start)?;
        before.trim_start().is_empty().then_some(start - from)
    }

    // Whether token `k` touches the token before it.
    fn touches(&self, k: usize) -> bool {
        k > 0
            && matches!((self.token(k - 1), self.token(k)), (Some(a), Some(b)) if a.end == b.start)
    }

    // The first token in `a..end` outside brackets that `hit` accepts. A
    // bracket that does not close before `end` hides the rest.
    fn find(&self, a: usize, end: usize, hit: impl Fn(Kind) -> bool) -> Option<usize> {
        let mut k = a;
        while k < end {
            let kind = self.token(k)?.kind;
            if hit(kind) {
                return Some(k);
            }
            k = match kind {
                Kind::Open(_) => self.close(k).filter(|&c| c < end)?,
                _ => k,
            } + 1;
        }
        None
    }

    // The bracket that closes the one opened at `open`.
    fn close(&self, open: usize) -> Option<usize> {
        step();
        let k = self.text.pairs.get(open).copied().flatten()?;
        (k > open).then_some(k)
    }

    // The bracket that opens the one closed at `close`.
    fn open(&self, close: usize) -> Option<usize> {
        step();
        let k = self.text.pairs.get(close).copied().flatten()?;
        (k < close).then_some(k)
    }

    // Arguments between the brackets at `open` and `close`, outside nested
    // brackets.
    fn arguments(&self, open: usize, close: usize) -> Vec<(usize, usize)> {
        let mut args = Vec::new();
        let mut start = open + 1;
        while start < close {
            let end = self
                .find(start, close, |k| k == Kind::Comma)
                .unwrap_or(close);
            args.push((start, end));
            start = end + 1;
        }
        args
    }

    // The first name of the receiver chain `name(.name)*` that ends at
    // the name `k`, joined by dots without spaces.
    fn head(&self, k: usize) -> usize {
        let mut h = k;
        while h >= 2
            && self.is(h - 1, Kind::Dot)
            && self.touches(h)
            && self.touches(h - 1)
            && self.word(h - 2).is_some()
        {
            h -= 2;
        }
        h
    }

    fn names(&self, h: usize, k: usize) -> Vec<&str> {
        (h..=k).step_by(2).filter_map(|j| self.word(j)).collect()
    }

    // Whether the `%` at `k` starts a node path rather than taking a
    // remainder: no operand ends before it.
    fn unary(&self, k: usize) -> bool {
        k == 0
            || match self.token(k - 1).map(|t| t.kind) {
                Some(Kind::Name) => self.word(k - 1).is_some_and(|w| KEYWORDS.contains(&w)),
                Some(Kind::Number | Kind::Text | Kind::Close(_)) => false,
                _ => true,
            }
    }

    // Whether the chain that starts at `h` continues a node path (`$e`,
    // `%e`, `$A/e`) or reads a field of another value (`a.e`, `f().e`).
    fn foreign(&self, h: usize) -> bool {
        if h == 0 {
            return false;
        }
        match self.token(h - 1).map(|t| t.kind) {
            Some(Kind::Dot) => true,
            Some(Kind::Dollar) => self.touches(h),
            Some(Kind::Percent) => self.touches(h) && self.unary(h - 1),
            Some(Kind::Slash) => {
                // Walk back over `name/` steps written without spaces to
                // the `$` or `%` that starts the path; a division has none.
                let mut j = h;
                loop {
                    if !self.touches(j) {
                        return false;
                    }
                    match self.token(j - 1).map(|t| t.kind) {
                        Some(Kind::Dollar) => return true,
                        Some(Kind::Percent) => return self.unary(j - 1),
                        Some(Kind::Slash) if j >= 2 && self.touches(j - 1) => {
                            if !matches!(
                                self.token(j - 2).map(|t| t.kind),
                                Some(Kind::Name | Kind::Number | Kind::Text)
                            ) {
                                return false;
                            }
                            j -= 2;
                        }
                        _ => return false,
                    }
                }
            }
            _ => false,
        }
    }

    // A class written as `Name(.Name)*` at `k`, with the token after it. A
    // container type such as `Array[Enemy]` names none.
    fn class_at(&self, k: usize) -> Option<(String, usize)> {
        self.word(k)?;
        let mut j = k;
        while self.is(j + 1, Kind::Dot) && self.word(j + 2).is_some() {
            j += 2;
        }
        if self.is(j + 1, Kind::Open(b'[')) {
            return None;
        }
        Some((self.names(k, j).join("."), j + 1))
    }

    // The class of a value that is one whole `Class.new(...)` call.
    fn built(&self, a: usize, end: usize) -> Option<String> {
        let open = self.find(a, end, |k| k == Kind::Open(b'('))?;
        let new = open.checked_sub(1).filter(|&n| n >= a)?;
        if self.close(open) != Some(end - 1) || self.word(new) != Some("new") {
            return None;
        }
        let names = self.names(self.head(new), new);
        (self.head(new) == a && names.len() >= 2).then(|| names[..names.len() - 1].join("."))
    }

    // The target of an assignment: a bare name or `self.name`.
    fn target(&self, a: usize, end: usize) -> Option<Target> {
        if self.head(end.checked_sub(1)?) != a {
            return None;
        }
        target(&self.names(a, end - 1))
    }

    // The name a plain string or StringName literal argument holds, read
    // from the raw text.
    fn literal(&self, (a, end): (usize, usize)) -> Option<&str> {
        let a = if end == a + 2
            && self.token(a).is_some_and(|t| {
                t.kind == Kind::Operator && self.text.masked.get(t.start..t.end) == Some("&")
            }) {
            a + 1
        } else {
            a
        };
        let t = self
            .token(a)
            .filter(|t| t.kind == Kind::Text && end == a + 1)?;
        let body = self.text.raw.get(t.start + 1..t.end.checked_sub(1)?)?;
        match tokens(body, 0).as_slice() {
            [w] if w.kind == Kind::Name && w.start == 0 && w.end == body.len() => Some(body),
            _ => None,
        }
    }

    // The method a handler argument names on the caller's own object:
    // `name`, `self.name` or `Callable(self, "name")`. A lambda, a bound
    // or computed callable, another object's method or a variable holding
    // a callable gives none.
    fn handler(&self, (a, end): (usize, usize), vars: &Vars) -> Option<String> {
        if self.word(a) == Some("Callable") && self.is(a + 1, Kind::Open(b'(')) {
            if self.close(a + 1) != Some(end - 1) {
                return None;
            }
            return match self.arguments(a + 1, end - 1).as_slice() {
                [object, name] if self.only_self(*object) => self.literal(*name).map(str::to_owned),
                _ => None,
            };
        }
        match self.target(a, end)? {
            // A variable of the name holds some other value.
            Target::Name(name) if vars.find(&name).is_some() => None,
            Target::Name(name) if matches!(name.as_str(), "super" | "null") => None,
            Target::Name(name) | Target::Own(name) => Some(name),
        }
    }

    fn only_self(&self, (a, end): (usize, usize)) -> bool {
        end == a + 1 && self.word(a) == Some("self")
    }
}

// Where a function line read as a suite starts.
struct Start<'s> {
    // Whether it is an arm of the innermost open `match`, where told.
    arm: Option<bool>,
    // Its leading whitespace, for a line read from its start.
    margin: Option<&'s str>,
    // How far it is indented, or the declaration it follows on its line.
    column: usize,
}

// Reads a suite: statements split at `;`, where a header such as `if c:`
// or `for x in list:` takes the rest of the line as its inner suite, read
// by the same loop one level deeper. `start` is None for a line of a
// lambda's body.
fn suite(
    b: &Body,
    mut a: usize,
    end: usize,
    indent: usize,
    start: Option<Start>,
    vars: &mut Vars,
    out: &mut Scan,
) {
    let mut indent = indent;
    // Only the first statement of a line can be an arm; after it, a `;` or
    // a colon ends the statement.
    let mut arm = match &start {
        Some(start) => start.arm,
        None if b.matched.get() => None,
        None => Some(false),
    };
    let mut first = true;
    while a < end && !b.spent.get() {
        let header = b
            .word(a)
            .filter(|w| matches!(*w, "if" | "elif" | "else" | "while" | "for" | "match"));
        if let Some(keyword) = header {
            // A typed loop variable's colon comes before `in`.
            let from = match keyword {
                "for" if b.word(a + 1).is_some() && b.is(a + 2, Kind::Colon) => {
                    b.class_at(a + 3).map_or(a + 3, |(_, next)| next)
                }
                _ => a + 1,
            };
            let colon = b.find(from, end, |k| k == Kind::Colon).unwrap_or(end);
            if keyword == "for" {
                for_loop(b, a + 1, colon, indent + 1, vars, out);
            } else {
                expression(b, a + 1, colon, indent, vars, out);
            }
            // The lines under a `match <expr>:` that ends a line it starts
            // are its arms; under any other `match` they are not told.
            if keyword == "match" && colon < end {
                match &start {
                    Some(start) => vars.matches.push(Open {
                        column: start.column,
                        margin: start
                            .margin
                            .filter(|m| first && colon > a + 1 && colon + 1 == end && uniform(m))
                            .map(str::to_owned),
                        arms: None,
                    }),
                    None => b.matched.set(true),
                }
            }
            (a, indent, arm, first) = (colon + 1, indent + 1, Some(false), false);
            continue;
        }
        // A match arm `pattern: body` has a colon before any assignment,
        // outside a lambda. A binding pattern `var name` is one only on an
        // arm's line; elsewhere `var` declares.
        let pattern = match b.word(a) {
            Some("var") => arm == Some(true),
            Some("const") => false,
            _ => true,
        };
        let colon = b.find(a, end, |k| {
            matches!(
                k,
                Kind::Colon | Kind::Assign | Kind::Update | Kind::Walrus | Kind::Semicolon
            )
        });
        if let Some(colon) = colon.filter(|&c| {
            b.is(c, Kind::Colon) && pattern && !(a..c).any(|j| b.word(j) == Some("func"))
        }) {
            // Each `var name` of an arm's pattern binds a local of the arm's
            // body, in effect in its guard too, as a loop variable is in its
            // loop. Off an arm's line it is a local of the rest of the block.
            let scope = indent + usize::from(arm == Some(true));
            for k in a..colon {
                if let Some(name) = b.word(k + 1).filter(|_| b.word(k) == Some("var")) {
                    vars.write(b.class, Target::Name(name.to_owned()));
                    vars.declare(Record::new(scope, name, None, false));
                }
            }
            expression(b, a, colon, indent, vars, out);
            (a, indent, arm, first) = (colon + 1, indent + 1, Some(false), false);
            continue;
        }
        let stop = b.find(a, end, |k| k == Kind::Semicolon).unwrap_or(end);
        // A `var` that may be an arm's pattern is declared before the rest
        // of its line is read.
        statement(b, a, stop, indent, arm.is_none(), vars, out);
        (a, arm, first) = (stop + 1, Some(false), false);
    }
}

// `for name[: Class] in values`: the loop variable is in effect in the
// loop's body.
fn for_loop(b: &Body, a: usize, end: usize, indent: usize, vars: &mut Vars, out: &mut Scan) {
    let Some(name) = b.word(a) else {
        return expression(b, a, end, indent, vars, out);
    };
    let (class, next) = match b.is(a + 1, Kind::Colon) {
        true => b
            .class_at(a + 2)
            .map_or((None, a + 2), |(c, n)| (Some(c), n)),
        false => (None, a + 1),
    };
    if b.word(next) != Some("in") {
        return expression(b, a, end, indent, vars, out);
    }
    expression(b, next + 1, end, indent, vars, out);
    // A loop variable writes the name it shares with a variable or member.
    vars.write(b.class, Target::Name(name.to_owned()));
    vars.declare(Record::new(indent, name, class.clone(), class.is_some()));
}

// A declaration `var|const name[: Class] [= value]`, the class it holds,
// whether that class is declared, and where its value starts. A declared
// class holds whatever is assigned; otherwise a `Class.new()` initializer
// gives the class.
fn declaration(
    b: &Body,
    a: usize,
    end: usize,
) -> Option<(String, Option<String>, bool, Option<usize>)> {
    let name = b.word(a + 1)?.to_owned();
    let typed = b.is(a + 2, Kind::Colon);
    let (class, next) = match typed {
        true => b
            .class_at(a + 3)
            .map_or((None, a + 3), |(c, n)| (Some(c), n)),
        false => (None, a + 2),
    };
    let value = b
        .token(next)
        .filter(|t| next < end && matches!(t.kind, Kind::Assign | Kind::Walrus))
        .map(|_| next + 1);
    let class = match typed {
        true => class,
        false => value.and_then(|v| b.built(v, end)),
    };
    Some((name, class, typed, value))
}

fn statement(
    b: &Body,
    a: usize,
    end: usize,
    indent: usize,
    early: bool,
    vars: &mut Vars,
    out: &mut Scan,
) {
    if matches!(b.word(a), Some("var" | "const")) {
        let Some((name, class, typed, value)) = declaration(b, a, end) else {
            return expression(b, a + 2, end, indent, vars, out);
        };
        // The line's preload scan binds `var s = preload("x.gd")` to the
        // script whose path is this declaration's own literal.
        let import = value
            .filter(|&v| {
                matches!(b.word(v), Some("preload" | "load")) && b.is(v + 1, Kind::Open(b'('))
            })
            .and_then(|v| b.token(v + 2).filter(|t| t.kind == Kind::Text))
            .and_then(|t| b.imports.iter().find(|i| i.0 == t.start + 1))
            .map(|i| i.1);
        let record = Record {
            import,
            ..Record::new(indent, &name, class.filter(|_| import.is_none()), typed)
        };
        if early {
            // It may be an arm's pattern variable, which writes the name.
            vars.write(b.class, Target::Name(record.name.clone()));
            vars.declare(record);
            return expression(b, a + 2, end, indent, vars, out);
        }
        expression(b, a + 2, end, indent, vars, out);
        return vars.declare(record);
    }
    // An operator after a lambda's `func` is the lambda body's own, which
    // the lambda reads, as in `return func(): e = make()`.
    if let Some(op) = b
        .find(a, end, |k| matches!(k, Kind::Assign | Kind::Update))
        .filter(|&op| !(a..op).any(|j| b.word(j) == Some("func")))
    {
        expression(b, a, op, indent, vars, out);
        expression(b, op + 1, end, indent, vars, out);
        if let Some(target) = b.target(a, op) {
            vars.write(b.class, target);
        }
        return;
    }
    expression(b, a, end, indent, vars, out);
}

// Calls, connections and lambdas in an expression.
fn expression(b: &Body, a: usize, end: usize, indent: usize, vars: &mut Vars, out: &mut Scan) {
    let mut k = a;
    while k < end && !b.spent.get() {
        if b.word(k).is_none() {
            k += 1;
            continue;
        }
        if let Some(open) = lambda_open(b, k) {
            k = lambda(b, open, end, indent, vars, out);
            continue;
        }
        if b.is(k + 1, Kind::Open(b'(')) {
            call(b, k, vars, out);
        }
        k += 1;
    }
}

// The bracket a lambda's parameters open at, for a lambda that starts at
// `k`: `func(...)` or `func name(...)`.
fn lambda_open(b: &Body, k: usize) -> Option<usize> {
    if b.word(k) != Some("func") {
        return None;
    }
    if b.is(k + 1, Kind::Open(b'(')) {
        return Some(k + 1);
    }
    (b.word(k + 1).is_some() && b.is(k + 2, Kind::Open(b'('))).then_some(k + 2)
}

// A lambda whose parameters open at `open`, read one level deeper; past
// the nesting limit the rest of the line gives nothing and the file reports
// a partial failure. Returns the token after its body.
fn lambda(
    b: &Body,
    open: usize,
    end: usize,
    indent: usize,
    vars: &mut Vars,
    out: &mut Scan,
) -> usize {
    let depth = b.depth.get();
    if depth >= NESTING {
        b.spent.set(true);
        let line = b.line_of(b.token(open).map_or(0, |t| t.start));
        out.error = Some(format!("lambda nesting limit exceeded at line {line}"));
        return end;
    }
    b.depth.set(depth + 1);
    let next = lambda_body(b, open, end, indent, vars, out);
    b.depth.set(depth);
    next
}

// The parameters are in effect in the lambda's body, on the line and in
// more deeply indented lines.
fn lambda_body(
    b: &Body,
    open: usize,
    end: usize,
    indent: usize,
    vars: &mut Vars,
    out: &mut Scan,
) -> usize {
    call(b, open - 1, vars, out);
    let Some(close) = b.close(open).filter(|&c| c < end) else {
        return end;
    };
    expression(b, open + 1, close, indent, vars, out);
    let scope = vars.visible.len();
    parameters(b, open, close, indent + 1, vars);
    let Some(colon) = b.find(close + 1, end, |k| k == Kind::Colon) else {
        vars.visible.truncate(scope);
        return close + 1;
    };
    // The body ends at the bracket or comma that ends the argument.
    let stop = b
        .find(colon + 1, end, |k| {
            matches!(k, Kind::Close(_) | Kind::Comma)
        })
        .unwrap_or(end);
    // A body on the following lines, outside this logical line, keeps the
    // parameters in effect there.
    if colon + 1 == end {
        vars.opened = true;
        return end;
    }
    // Each line of a body inside the logical line is a suite of its own,
    // indented as written: a block's variables end where it does.
    let declared = vars.visible.len();
    let mut a = colon + 1;
    while a < stop && !b.spent.get() {
        let mut e = a + 1;
        let mut depth = 0usize;
        while e < stop {
            match b.token(e - 1).map(|t| t.kind) {
                Some(Kind::Open(_)) => depth += 1,
                Some(Kind::Close(_)) => depth = depth.saturating_sub(1),
                _ => {}
            }
            let (Some(prev), Some(next)) = (b.token(e - 1), b.token(e)) else {
                break;
            };
            if depth == 0 && b.line_of(prev.start) != b.line_of(next.start) {
                break;
            }
            e += 1;
        }
        let line = match b.column(a) {
            Some(column) => {
                let records = &vars.records;
                let mut k = 0;
                vars.visible.retain(|&r| {
                    k += 1;
                    k <= declared || records[r].indent <= column
                });
                column
            }
            None => indent + 1,
        };
        suite(b, a, e, line, None, vars, out);
        a = e;
    }
    vars.visible.truncate(scope);
    stop
}

// Parameters between brackets: `name[: Class][ = default]`. A default is
// an argument like any caller's, so the declared class holds.
fn parameters(b: &Body, open: usize, close: usize, indent: usize, vars: &mut Vars) {
    for (a, end) in b.arguments(open, close) {
        let Some(name) = b.word(a) else {
            continue;
        };
        let class = b
            .class_at(a + 2)
            .filter(|&(_, next)| {
                b.is(a + 1, Kind::Colon) && (next == end || b.is(next, Kind::Assign))
            })
            .map(|(c, _)| c);
        vars.declare(Record::new(indent, name, class.clone(), class.is_some()));
    }
}

// A call at the name `k`, named by the method with at most one receiver
// before it. A receiver chain decides the class:
// `r.m()` reads the innermost variable `r`, else the member `r`;
// `self.r.m()` always the member; a chain that continues a node path or
// reads a field of another value binds to nothing by its name.
fn call(b: &Body, k: usize, vars: &mut Vars, out: &mut Scan) {
    let Some(t) = b.token(k) else {
        return;
    };
    let h = b.head(k);
    let names = b.names(h, k);
    let name = match names.as_slice() {
        [.., receiver, method] => format!("{receiver}.{method}"),
        _ => names.concat(),
    };
    if names.len() == 1
        && matches!(
            name.as_str(),
            "if" | "for" | "while" | "switch" | "load" | "preload" | "return"
        )
    {
        return;
    }
    let foreign = b.foreign(h);
    let mut pending = None;
    match names.as_slice() {
        // `Class.new().m()` calls the class's method; a class its leading
        // name hides gives the call no class.
        [_] if k >= 2 && b.is(k - 1, Kind::Dot) && b.is(k - 2, Kind::Close(b')')) => {
            let made = b.open(k - 2).and_then(|open| {
                let new = open.checked_sub(1).filter(|&n| b.word(n) == Some("new"))?;
                let names = b.names(b.head(new), new);
                (names.len() >= 2 && !b.foreign(b.head(new)))
                    .then(|| names[..names.len() - 1].join("."))
            });
            if let Some(made) = made {
                let lead = vars.lead(&made);
                pending = Some((Holder::Built(made, lead), Otherwise::Keep, Otherwise::Keep));
            }
        }
        _ if foreign => {}
        // A member whose class is not decided binds by its name, as the
        // same member written bare does.
        ["self", receiver, _] => {
            pending = Some((
                Holder::Member(b.class, (*receiver).to_owned()),
                Otherwise::Keep,
                Otherwise::Keep,
            ))
        }
        // A variable that preloads a script, or holds a class, decides;
        // any other variable holds a value of no known class.
        [receiver, _] if !matches!(*receiver, "self" | "super") => match vars.find(receiver) {
            Some(i) if vars.records[i].import.is_some() => {
                pending = Some((Holder::Script(i), Otherwise::Drop, Otherwise::Drop))
            }
            Some(i) if vars.records[i].class.is_some() => {
                pending = Some((Holder::Local(i), Otherwise::Drop, Otherwise::Drop))
            }
            Some(_) => return,
            None => {
                pending = Some((
                    Holder::Member(b.class, (*receiver).to_owned()),
                    Otherwise::Keep,
                    Otherwise::Keep,
                ))
            }
        },
        _ => {}
    }
    out.call(b.caller, &name, b.line_of(t.start));
    let index = out.references.len() - 1;
    let r = &mut out.references[index];
    r.foreign = foreign || names.len() > 2 && !matches!(names.as_slice(), ["self", _, _]);
    if let Some((holder, unheld, missing)) = pending {
        vars.pending.push(Pending {
            slot: Slot::Call(index),
            holder,
            unheld,
            missing,
        });
    }
    // Only a call on the current object can select a method from its class.
    // The string argument must occupy the whole first argument expression.
    let dispatch = match names.as_slice() {
        ["call"] | ["self", "call"] => Some("call"),
        ["callv"] | ["self", "callv"] => Some("callv"),
        _ => None,
    };
    if let Some(dispatch) =
        dispatch.filter(|name| !foreign && (names.len() == 2 || vars.find(name).is_none()))
    {
        if let Some(target) = b.close(k + 1).and_then(|close| {
            let args = b.arguments(k + 1, close);
            // callv takes a method and one array of arguments. Don't
            // assume that a computed value is an array.
            if dispatch == "callv" {
                let [_, (start, end)] = args.as_slice() else {
                    return None;
                };
                if !b.is(*start, Kind::Open(b'[')) || b.close(*start) != end.checked_sub(1) {
                    return None;
                }
            }
            args.first().and_then(|&arg| b.literal(arg))
        }) {
            vars.dispatch
                .push((out.references.len(), b.class, dispatch));
            out.call(b.caller, &format!("self.{target}"), b.line_of(t.start));
        }
    }
    if names.last() == Some(&"connect") && !foreign {
        connection(b, h, k, vars, out);
    }
}

// A signal connection at the `connect` name `k`, whose chain starts at
// `h`: `hit.connect(handler)`, `self.hit.connect(handler)` and
// `receiver.hit.connect(handler)` on a signal, and `connect("hit",
// handler)` or `receiver.connect("hit", handler)` on an object. A signal
// or handler that is not written as a name or a literal gives none, and so
// does a receiver variable whose class is not known.
fn connection(b: &Body, h: usize, k: usize, vars: &mut Vars, out: &mut Scan) {
    let Some(close) = b.close(k + 1) else {
        return;
    };
    let names = b.names(h, k);
    let prefix = &names[..names.len() - 1];
    let args = b.arguments(k + 1, close);
    let (receiver, signal, handler) = match args.first().and_then(|&a| b.literal(a)) {
        Some(signal) => {
            // Object.connect(signal, callable), or the older form with a
            // target object and a method name, which must be the caller.
            let receiver = match prefix {
                [] | ["self"] => None,
                _ => match target(prefix) {
                    Some(receiver) => Some(receiver),
                    None => return,
                },
            };
            let handler = match args.as_slice() {
                [_, object, name, ..] if b.literal(*name).is_some() => b
                    .literal(*name)
                    .filter(|_| b.only_self(*object))
                    .map(str::to_owned),
                [_, callable, ..] => b.handler(*callable, vars),
                _ => None,
            };
            (receiver, signal, handler)
        }
        None => {
            let Some((signal, held)) = prefix.split_last() else {
                return;
            };
            let receiver = match held {
                // A variable of the signal's name holds some other value.
                [] if vars.find(signal).is_some() => return,
                [] | ["self"] => None,
                _ => match target(held) {
                    Some(receiver) => Some(receiver),
                    None => return,
                },
            };
            let handler = args.first().and_then(|&a| b.handler(a, vars));
            (receiver, *signal, handler)
        }
    };
    let Some(handler) = handler else {
        return;
    };
    if matches!(signal, "self" | "super")
        || matches!(&receiver, Some(Target::Name(r)) if matches!(r.as_str(), "self" | "super"))
    {
        return;
    }
    // A receiver variable of known class declares the signal; a receiver
    // that is no variable or member may be an autoload singleton.
    let pending = match &receiver {
        None => None,
        Some(Target::Own(name)) => Some((
            Holder::Member(b.class, name.clone()),
            Otherwise::Drop,
            Otherwise::Drop,
        )),
        Some(Target::Name(name)) => match vars.find(name) {
            Some(i) => {
                let r = &vars.records[i];
                if r.class.is_none() || r.import.is_some() {
                    return;
                }
                Some((Holder::Local(i), Otherwise::Drop, Otherwise::Drop))
            }
            None => Some((
                Holder::Member(b.class, name.clone()),
                Otherwise::Drop,
                Otherwise::Keep,
            )),
        },
    };
    let (Some(first), Some(last)) = (b.token(h), b.token(close)) else {
        return;
    };
    out.connections.push(Connection {
        caller: b.caller,
        line: b.line_of(first.start),
        end: b.line_of(last.start),
        receiver: match receiver {
            Some(Target::Name(name)) => Some(name),
            _ => None,
        },
        class: None,
        binding: None,
        signal: signal.to_owned(),
        handler,
        text: b
            .text
            .raw
            .get(first.start..last.end)
            .unwrap_or_default()
            .trim()
            .to_owned(),
    });
    if let Some((holder, unheld, missing)) = pending {
        vars.pending.push(Pending {
            slot: Slot::Connection(out.connections.len() - 1),
            holder,
            unheld,
            missing,
        });
    }
}

// A class-level logical line indented `column` far: member declarations,
// which hide global names such as autoloads in their class, and assignments
// to members in property accessors.
fn class_line(b: &Body, a: usize, end: usize, column: usize, vars: &mut Vars, out: &mut Scan) {
    let mut a = a;
    // A property accessor's body runs to the same `;` as its header.
    let mut carried = None;
    while a < end {
        let stop = carried
            .take()
            .unwrap_or_else(|| b.find(a, end, |k| k == Kind::Semicolon).unwrap_or(end));
        // Annotations such as `@onready` or `@export_range(1, 5)`, then
        // `static`.
        let mut k = a;
        while b.token(k).is_some_and(|t| {
            t.kind == Kind::Operator && b.text.masked.get(t.start..t.end) == Some("@")
        }) && b.word(k + 1).is_some()
        {
            k += 2;
            if b.is(k, Kind::Open(b'(')) {
                k = b.close(k).map_or(stop, |c| c + 1);
            }
        }
        if b.word(k) == Some("static") {
            k += 1;
        }
        // The declaration a member line starts with, and its initializer's
        // `=`, which are no writes.
        let mut own = None;
        match b.word(k) {
            Some("var" | "const" | "enum") => {
                if let Some(name) = b.word(k + 1) {
                    out.members
                        .insert(format!("{}.{name}", out.defs[b.class].name));
                }
                if b.word(k) != Some("enum") {
                    if let Some((name, class, typed, value)) = declaration(b, k, stop) {
                        own = Some((k, value.map(|v| v - 1)));
                        // A second declaration of the name, such as a local
                        // of an accessor's body, writes the member.
                        let key = (b.class, name.clone());
                        if vars.members.contains_key(&key) {
                            vars.written.insert(key);
                        } else {
                            vars.members.insert(key, vars.records.len());
                            vars.records.push(Record::new(0, &name, class, typed));
                        }
                    }
                }
            }
            // A property accessor's body follows its colon.
            Some("set" | "get") => {
                if let Some(colon) = b.find(k, stop, |t| t == Kind::Colon) {
                    (a, carried) = (colon + 1, Some(stop));
                    continue;
                }
            }
            _ => {}
        }
        if b.word(k) != Some("enum") {
            class_writes(b, a, stop, column, own, vars, out);
        }
        a = stop + 1;
    }
}

// Counts every write on a class-level statement, wherever it stands in
// it: in an accessor's body after a header such as `if c:`, or in a lambda
// of an initializer. An assignment or compound assignment to a bare name
// or `self.name`, and a loop or pattern variable of a name, write that
// member. `own` is the declaration the statement starts with and its
// initializer's `=`. A lambda is read as in a function, so its parameters
// and locals hide the members of their names.
fn class_writes(
    b: &Body,
    a: usize,
    end: usize,
    column: usize,
    own: Option<(usize, Option<usize>)>,
    vars: &mut Vars,
    out: &mut Scan,
) {
    let mut j = a;
    while j < end {
        if let Some(open) = lambda_open(b, j) {
            j = unseen(vars, out, |vars, out| {
                lambda(b, open, end, column, vars, out)
            });
            continue;
        }
        if b.is(j, Kind::Assign) || b.is(j, Kind::Update) {
            if j > a && own.is_none_or(|(_, op)| op != Some(j)) && b.word(j - 1).is_some() {
                let h = b.head(j - 1);
                if let Some(target) = (!b.foreign(h))
                    .then(|| target(&b.names(h, j - 1)))
                    .flatten()
                {
                    vars.write(b.class, target);
                }
            }
        } else if matches!(b.word(j), Some("for" | "var")) && own.is_none_or(|(k, _)| k != j) {
            if let Some(name) = b.word(j + 1) {
                vars.write(b.class, Target::Name(name.to_owned()));
            }
        }
        j += 1;
    }
}

// Reads class-level code with the function-scope reader: its writes and
// declarations count, while the calls and connections it finds belong to
// no function and are dropped.
fn unseen<R>(vars: &mut Vars, out: &mut Scan, read: impl FnOnce(&mut Vars, &mut Scan) -> R) -> R {
    let pending = vars.pending.len();
    let dispatch = vars.dispatch.len();
    let mut scratch = Scan::default();
    let result = read(vars, &mut scratch);
    vars.pending.truncate(pending);
    vars.dispatch.truncate(dispatch);
    if out.error.is_none() {
        out.error = scratch.error;
    }
    result
}

// Reads the logical line that starts at line index `i` from byte `from`,
// and returns the number of its last line.
#[allow(clippy::too_many_arguments)]
fn read(
    raws: &[&str],
    code: &[String],
    i: usize,
    from: usize,
    indent: Option<usize>,
    owner: Owner,
    vars: &mut Vars,
    out: &mut Scan,
) -> usize {
    let text = logical(raws, code, i, from);
    // In a function, the preloads of the following lines joined into this
    // one bind where they stand in the joined text, as the first line's do.
    let (caller, class, first) = owner;
    let mut imports = first.to_vec();
    if indent.is_some() {
        for (k, &start) in text.starts.iter().enumerate().skip(1) {
            let line = (raws[i + k], code[i + k].as_str(), i + k + 1);
            for (pos, import) in preloads(line, 0, None, out) {
                imports.push((start + pos, import));
            }
        }
    }
    let b = Body::new(&text, i + 1, (caller, class, &imports));
    let end = text.tokens.len();
    match indent {
        // A line of the body, unlike a body after `func ...:` on the
        // declaration's line, may be a `match` arm.
        Some(indent) => {
            let start = match from {
                0 => {
                    let line = code[i].as_str();
                    let margin = &line[..line.len() - line.trim_start().len()];
                    // A line that continues the one before, after a `\` or
                    // inside a string, starts no statement: it is no arm
                    // and closes no `match`, however it is indented.
                    let continued = std::mem::take(&mut vars.continues)
                        || raws[i].len() - raws[i].trim_start().len() != margin.len();
                    Start {
                        arm: (!continued).then(|| vars.arm(margin)).flatten(),
                        margin: Some(margin),
                        column: margin.len(),
                    }
                }
                _ => Start {
                    arm: Some(false),
                    margin: None,
                    column: indent.saturating_sub(1),
                },
            };
            let column = start.column;
            suite(&b, 0, end, indent, Some(start), vars, out);
            // A lambda on the line that opens a `match`, or a `\` that
            // continues the line, leaves the lines under it untold.
            vars.continues = text.masked.trim_end().ends_with('\\');
            if b.matched.get() || vars.continues {
                vars.matches.push(Open {
                    column,
                    margin: None,
                    arms: None,
                });
            }
        }
        None => {
            let line = code[i].as_str();
            class_line(&b, 0, end, line.len() - line.trim_start().len(), vars, out)
        }
    }
    i + text.starts.len()
}

// Settles each call and connection by its receiver, once every write in
// the receiver's scope has been read, and drops the preloads of members
// written in their class besides their declaration.
fn settle(vars: &Vars, out: &mut Scan) {
    let mut dropped_calls = HashSet::new();
    let mut dropped_connections = HashSet::new();
    // A later method declaration can shadow Object.call or Object.callv. Restrict dispatch
    // to a method actually declared on this class, regardless of file order.
    if !vars.dispatch.is_empty() {
        let methods: HashSet<_> = out
            .defs
            .iter()
            .filter(|d| d.kind == "function")
            .map(|d| d.name.as_str())
            .collect();
        for &(slot, class, method) in &vars.dispatch {
            let owner = &out.defs[class].name;
            let r = &out.references[slot];
            let target = r.name.trim_start_matches("self.");
            let dispatcher = format!("{owner}.{method}");
            if methods.contains(dispatcher.as_str())
                || out.members.contains(&dispatcher)
                || !methods.contains(format!("{owner}.{target}").as_str())
            {
                dropped_calls.insert(slot);
            }
        }
    }
    for p in &vars.pending {
        let outcome = vars.held(&p.holder);
        let otherwise = match outcome {
            Ok(_) => None,
            Err(true) => Some(p.unheld),
            Err(false) => Some(p.missing),
        };
        match (&p.slot, outcome) {
            (&Slot::Call(i), Ok((class, binding))) => {
                let r = &mut out.references[i];
                r.class = class;
                r.binding = binding;
            }
            (&Slot::Connection(i), Ok((class, binding))) => {
                let c = &mut out.connections[i];
                c.class = class;
                c.binding = binding;
                c.receiver = None;
            }
            (&Slot::Call(i), Err(_)) => {
                if matches!(otherwise, Some(Otherwise::Drop)) {
                    dropped_calls.insert(i);
                }
            }
            (&Slot::Connection(i), Err(_)) => {
                if matches!(otherwise, Some(Otherwise::Drop)) {
                    dropped_connections.insert(i);
                }
            }
        }
    }
    let mut index = 0;
    out.references.retain(|_| {
        index += 1;
        !dropped_calls.contains(&(index - 1))
    });
    let mut index = 0;
    out.connections.retain(|_| {
        index += 1;
        !dropped_connections.contains(&(index - 1))
    });
    // A member's preload, like any fact of its initializer, holds only
    // while nothing else writes it.
    for (class, name) in &vars.written {
        let key = format!("{}.{name}", out.defs[*class].name);
        out.aliases.remove(&key);
        out.alias_vars.remove(&key);
    }
}

// The singletons a project file's `[autoload]` section declares, by name.
// A name declared twice is dropped rather than guessed.
pub(super) fn autoloads(text: &str) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let mut twice = HashSet::new();
    let mut section = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line == "[autoload]";
            continue;
        }
        let Some((name, value)) = line.split_once('=').filter(|_| section) else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        let Some(path) = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .filter(|v| !v.contains(['"', '\\']))
        else {
            continue;
        };
        if !re!(r"^\w+$").is_match(name) {
            continue;
        }
        if names.insert(name.to_owned(), path.to_owned()).is_some() {
            twice.insert(name.to_owned());
        }
    }
    names.retain(|name, _| !twice.contains(name));
    names
}

// The input is masked, so only outer commas separate parameters.
// Preserve the state across lines, including nested default expressions.
#[derive(Default)]
struct Parameters {
    depth: usize,
    expect_name: bool,
}
impl Parameters {
    // Declares the parameters on a signature line and returns the body
    // after the signature's colon once its parameters close.
    fn scan<'a>(&mut self, line: &'a str, indent: usize, vars: &mut Vars) -> Option<&'a str> {
        let text = Logical::new(line.to_owned(), line.to_owned(), vec![0], tokens(line, 0));
        let b = Body::new(&text, 0, (0, 0, &[]));
        for (k, t) in text.tokens.iter().enumerate() {
            match t.kind {
                Kind::Open(_) => {
                    self.depth += 1;
                    self.expect_name = self.depth == 1;
                }
                Kind::Close(_) => {
                    self.depth = self.depth.saturating_sub(1);
                    if self.depth == 0 {
                        self.expect_name = false;
                        let colon = text.tokens[k + 1..]
                            .iter()
                            .find(|t| t.kind == Kind::Colon)?;
                        return line.get(colon.end..);
                    }
                }
                Kind::Comma if self.depth == 1 => self.expect_name = true,
                _ if self.expect_name => {
                    self.expect_name = false;
                    let Some(name) = b.word(k) else {
                        continue;
                    };
                    // `name: Class` followed by a comma, a default, the
                    // closing bracket or the end of the line.
                    let class = b
                        .class_at(k + 2)
                        .filter(|&(_, next)| {
                            b.is(k + 1, Kind::Colon)
                                && (next == text.tokens.len()
                                    || matches!(
                                        text.tokens[next].kind,
                                        Kind::Comma | Kind::Assign | Kind::Close(_)
                                    ))
                        })
                        .map(|(c, _)| c);
                    vars.declare(Record::new(indent, name, class.clone(), class.is_some()));
                }
                _ => {}
            }
        }
        None
    }
}

// Records the scripts a line preloads from byte `from` on. A preload
// declared outside a function is an alias of `class`; one declared in a
// function binds the variable, by the position of its path on the line.
fn preloads(
    (raw, masked, line): (&str, &str, usize),
    from: usize,
    class: Option<usize>,
    out: &mut Scan,
) -> Vec<(usize, usize)> {
    let mut binding = Vec::new();
    for c in re!(r#"\b(?:preload|load)\s*\(\s*["']( *)["']"#).captures_iter(masked) {
        let (Some(whole), Some(quoted)) = (c.get(0), c.get(1)) else {
            continue;
        };
        let path = &raw[quoted.range()];
        if !path.ends_with(".gd") || whole.start() < from {
            continue;
        }
        if let Some(alias) =
            re!(r"\b(const|var)\s+(\w+)[^=]*=\s*$").captures(&masked[..whole.start()])
        {
            match class {
                None => binding.push((quoted.start(), out.imports.len())),
                Some(class) => {
                    let key = format!("{}.{}", out.defs[class].name, &alias[2]);
                    if &alias[1] == "var" {
                        out.alias_vars.insert(key.clone());
                    }
                    out.aliases.insert(key, path.into());
                }
            }
        }
        out.imports.push((path.into(), line));
    }
    binding
}

pub(super) fn gdscript(path: &str, src: &str, out: &mut Scan) {
    let code = lines(src, true, out);
    if src.trim().is_empty() {
        return;
    }
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .rsplit_once('.')
        .map_or(path, |p| p.0);
    let (line, name) = code
        .iter()
        .enumerate()
        .find_map(|(i, s)| {
            re!(r"^class_name\s+(\w+)")
                .captures(s)
                .and_then(|c| Some((i + 1, c.get(1)?.as_str())))
        })
        .inspect(|_| out.class_name = true)
        .unwrap_or((1, stem));
    let root = out.define("class", name, &format!("class {name}"), line);
    out.defs[root].end = code.len();
    let mut classes = vec![(0, root)];
    let mut vars = Vars::default();
    let mut params = Parameters::default();
    // The open function: its indentation, definition and class.
    let mut function: Option<(usize, usize, usize)> = None;
    // The last line already read as part of a logical line.
    let mut joined = 0;
    // The last line already read as part of a function's logical line.
    let mut body_joined = 0;
    // The indentation of a class-level statement whose lambda's body is on
    // the lines under it.
    let mut lambda_block: Option<usize> = None;
    let raws: Vec<_> = src.lines().collect();
    for (i, (raw, masked)) in raws.iter().zip(code.iter()).enumerate() {
        let line = i + 1;
        let s = masked.trim();
        if s.is_empty() {
            continue;
        }
        let indent = masked.len() - masked.trim_start().len();
        if let Some((col, idx, owner)) = function.filter(|_| params.depth > 0) {
            // The closing delimiter may align with the declaration, even
            // inside an inner class. Resume indentation tracking on the body.
            let def = &mut out.defs[idx];
            def.end = line;
            def.signature.push(' ');
            def.signature.push_str(&normalize(s));
            for &(_, class) in classes.iter().skip(1) {
                out.defs[class].end = line;
            }
            if let Some(body) = params.scan(s, col, &mut vars) {
                let from = indent + s.len() - body.len();
                let binding = preloads((raw, masked, line), from, None, out);
                let at = (idx, owner, &binding[..]);
                joined = read(&raws, &code, i, from, Some(col + 1), at, &mut vars, out);
                body_joined = joined;
            }
            continue;
        }
        while classes.len() > 1 && classes.last().is_some_and(|entry| entry.0 >= indent) {
            classes.pop();
        }
        for &(_, idx) in classes.iter().skip(1) {
            out.defs[idx].end = line
        }
        if function.is_some_and(|(col, _, _)| col >= indent) {
            function = None;
            vars.visible.clear();
            vars.matches.clear();
            vars.continues = false;
        }
        let continued = line <= joined;
        if !continued && lambda_block.is_some_and(|col| col >= indent) {
            lambda_block = None;
            vars.matches.clear();
            vars.continues = false;
        }
        if !continued {
            let records = &vars.records;
            vars.visible.retain(|&r| records[r].indent <= indent);
        }
        let mut class = classes.last().map_or(root, |entry| entry.1);
        if let Some(c) = re!(r"^class\s+(\w+)").captures(s) {
            if classes.len() >= NESTING {
                out.error = Some(format!("class nesting limit exceeded at line {line}"));
                break;
            }
            let qualified = format!("{}.{}", out.defs[class].name, &c[1]);
            class = out.define("class", &qualified, s, line);
            classes.push((indent, class));
        }
        if let Some(c) =
            re!(r#"^\s*(?:(?:class_name|class)\s+\w+\s+)?extends\s+["']?([\w.]+| +)["']?"#)
                .captures(masked)
        {
            let Some(name) = c.get(1).and_then(|m| raw.get(m.range())) else {
                continue;
            };
            if name.ends_with(".gd") {
                out.imports.push((name.into(), line))
            }
            out.extends(class, name, line);
        }
        // A line that opens a function binds the preloads of its inline
        // body to function variables, as the body's following lines do, and
        // so does a line of a class-level lambda's body.
        let declared = re!(r"^(?:static\s+)?(func|signal)\s+(\w+)").captures(s);
        let opens = declared.as_ref().is_some_and(|c| &c[1] == "func");
        let alias_class = (function.is_none() && !opens && lambda_block.is_none()).then_some(class);
        // A line joined into a function's earlier one had its preloads read
        // with it.
        let binding = if line <= body_joined {
            Vec::new()
        } else {
            preloads((raw, masked, line), 0, alias_class, out)
        };
        // Each line has one reader: a line that opens a function, with its
        // parameters and inline body, is the function's, and a line of a
        // class-level lambda's body is read as a function's line.
        if function.is_none() && !continued && !opens {
            if lambda_block.is_some() {
                let at = (root, class, &binding[..]);
                joined = unseen(&mut vars, out, |vars, out| {
                    read(&raws, &code, i, 0, Some(indent), at, vars, out)
                });
            } else {
                let at = (root, class, &[][..]);
                vars.opened = false;
                joined = read(&raws, &code, i, 0, None, at, &mut vars, out);
                if std::mem::take(&mut vars.opened) {
                    lambda_block = Some(indent);
                }
            }
        }
        if let Some(c) = declared {
            let qualified = format!("{}.{}", out.defs[class].name, &c[2]);
            if &c[1] == "signal" {
                out.define("signal", &qualified, s, line);
            } else {
                let idx = out.define("function", &qualified, s, line);
                function = Some((indent, idx, class));
                if let Some(body) = params.scan(s, indent, &mut vars) {
                    let from = indent + s.len() - body.len();
                    let at = (idx, class, &binding[..]);
                    joined = read(&raws, &code, i, from, Some(indent + 1), at, &mut vars, out);
                    body_joined = joined;
                }
            }
        } else if let Some((_, idx, owner)) = function {
            out.defs[idx].end = line;
            if !continued {
                let at = (idx, owner, &binding[..]);
                joined = read(&raws, &code, i, 0, Some(indent), at, &mut vars, out);
                body_joined = joined;
            }
        } else if s.starts_with("func ") || s == "func" || s == "class_name" {
            out.error = Some(format!("invalid declaration at line {line}"));
        }
    }
    settle(&vars, out);
}

#[path = "dreammaker_dispatch.rs"]
mod dreammaker_dispatch;

pub(super) fn dreammaker(src: &str, out: &mut Scan) {
    let code = lines(src, false, out);
    let mut previous = "";
    let mut owners: Vec<(usize, String, Option<usize>)> = Vec::new();
    let mut function: Option<(usize, usize)> = None;
    let mut parents = HashMap::new();
    let mut variables = None;
    for (i, (raw, masked)) in src.lines().zip(code.iter()).enumerate() {
        let line = i + 1;
        let s = masked.trim();
        if s.is_empty() {
            continue;
        }
        if s.starts_with('#') {
            previous = "";
            if let Some(c) = re!(r#"^\s*#\s*include\s*(?:"( *)"|<([^>]+)>)"#).captures(masked) {
                if let Some(path) = c.get(1) {
                    out.imports.push((raw[path.range()].into(), line));
                } else if let Some(path) = c.get(2) {
                    out.library_imports.push((raw[path.range()].into(), line));
                }
            }
            continue;
        }
        let indent = masked.len() - masked.trim_start().len();
        while owners.last().is_some_and(|p| p.0 >= indent) {
            owners.pop();
        }
        for &(_, _, id) in &owners {
            if let Some(id) = id {
                out.defs[id].end = line
            }
        }
        if variables.is_some_and(|col| indent > col) {
            continue;
        }
        variables = None;
        if let Some((col, caller)) = function {
            if col < indent {
                out.defs[caller].end = line;

                if let Some(target) = dreammaker_dispatch::dispatch(previous, masked, raw) {
                    out.call(caller, &target, line);
                }
                previous = masked;

                calls(s, caller, line, out);
                continue;
            }
            function = None;
        }
        if let Some(c) = re!(r"^parent_type\s*=\s*(/[\w/]+)").captures(s) {
            if let Some((_, _, Some(id))) = owners.last() {
                parents.insert(*id, (c[1].to_owned(), line));
            }
            continue;
        }
        let Some(c) = re!(r"^(/?[\w/]+)\s*(?:$|\(|\{)").captures(s) else {
            continue;
        };
        // In a var block even a bare path such as list/items declares a
        // field, not a new subtype. Resume types at the next dedent.
        if c[1]
            .trim_matches('/')
            .split('/')
            .take_while(|part| !matches!(*part, "proc" | "verb"))
            .any(|part| matches!(part, "var" | "const" | "static" | "tmp" | "global" | "set"))
        {
            variables = Some(indent);
            continue;
        }
        let prefix = if c[1].starts_with('/') {
            ""
        } else {
            owners.last().map_or("", |p| p.1.as_str())
        };
        if prefix.len() + c[1].len() > 2048 {
            out.error = Some(format!("type path too long at line {line}"));
            break;
        }
        let path = format!("{prefix}/{}", c[1].trim_matches('/'));
        if let Some((_, tail)) = s.split_once('(') {
            let Some((base, name)) = path.rsplit_once('/') else {
                continue;
            };
            let (owner, kind) = if let Some(t) = base.strip_suffix("/verb") {
                (t, "verb")
            } else {
                (base.strip_suffix("/proc").unwrap_or(base), "proc")
            };
            let qualified = if owner.is_empty() {
                name.into()
            } else {
                format!("{owner}.{name}")
            };
            let caller = out.define(kind, &qualified, s, line);
            previous = "";
            function = Some((indent, caller));
            if let Some((_, body)) = tail.split_once(')') {
                calls(body, caller, line, out)
            }
        } else {
            let id = if path.ends_with("/proc") || path.ends_with("/verb") {
                None
            } else {
                let idx = out.define("type", &path, s, line);
                if let Some((base, _)) = path.rsplit_once('/').filter(|p| !p.0.is_empty()) {
                    parents.insert(idx, (base.to_owned(), line));
                }
                Some(idx)
            };
            owners.push((indent, path, id));
        }
    }
    let mut parents: Vec<_> = parents.into_iter().collect();
    parents.sort_by_key(|p| p.0);
    for (idx, (base, line)) in parents {
        out.extends(idx, &base, line)
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[test]
    fn gdscript_literal_dispatch_only_on_current_object() {
        let mut out = Scan::default();
        gdscript(
            "cart.gd",
            r#"extends Node
func checkout(other, dynamic):
    call("subtotal")
    self.call(&"shipping", 1)
    callv("subtotal", [])
    self.callv("shipping", [1])
    callv("cancelled", arg)
    other.callv("cancelled", [])
    callv("cancelled", [], [])
    other.call("cancelled")
    call(dynamic)
    call("cancelled" + dynamic)
    call("unknown")
func subtotal():
    pass
func shipping(n):
    pass
func cancelled():
    pass
class Wrapper:
    func checkout():
        call("cancelled")
        callv("cancelled", [])
    func callv(name, args):
        pass
    func cancelled():
        pass
    func call(name):
        pass
"#,
            &mut out,
        );
        assert!(out.error.is_none());
        let seen: Vec<_> = out
            .references
            .iter()
            .filter(|r| {
                !r.foreign
                    && r.name.starts_with("self.")
                    && !matches!(r.name.as_str(), "self.call" | "self.callv")
            })
            .map(|r| (r.name.as_str(), r.line))
            .collect();
        assert_eq!(
            seen,
            [
                ("self.subtotal", 3),
                ("self.shipping", 4),
                ("self.subtotal", 5),
                ("self.shipping", 6)
            ]
        );
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
