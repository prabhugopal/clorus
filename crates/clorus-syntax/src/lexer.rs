/// Lexer/Tokenizer for Clojure-like syntax

use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{One, Signed, ToPrimitive, Zero};

/// Source code span tracking line, column, and position
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub start: usize,   // Character position in input
    pub end: usize,
    pub line: usize,    // Line number (1-indexed)
    pub column: usize,  // Column number (1-indexed)
}

impl Span {
    pub fn new(start: usize, end: usize, line: usize, column: usize) -> Self {
        Span { start, end, line, column }
    }

    /// The span of a token that has no place in a source (one made from a
    /// form): line and column 0, as positions count from 1.
    pub fn dummy() -> Self {
        Span { start: 0, end: 0, line: 0, column: 0 }
    }
}

/// How the lexer's errors for input that ends inside a string, character or
/// regex literal begin.
pub const UNTERMINATED: &str = "Unterminated";

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    // Delimiters
    LParen(Span),
    RParen(Span),
    LBracket(Span),
    RBracket(Span),
    LBrace(Span),
    RBrace(Span),

    // Reader macros
    ShorthandFnStart(Span),  // #(
    HashSetStart(Span),      // #{
    ReaderDiscard(Span),     // #_ (discard next form)
    ReaderCond(Span),        // #? (reader conditional)
    ReaderCondSplice(Span),  // #?@ (splicing reader conditional)
    Tag(String, Span),       // #tag (tagged literal: #uuid, #inst, ...)
    /// `#:ns` before a map: its keys' namespace. `#::` and `#::alias` are
    /// auto-resolved: the text starts with `:` (`":"`, `":alias"`).
    NamespacedMap(String, Span),
    VarQuote(Span),          // #' (var quote)
    Meta(Span),              // ^ (metadata prefix)
    Quote(Span),             // '
    SyntaxQuote(Span),       // ` (backtick)
    Unquote(Span),           // ~
    UnquoteSplicing(Span),   // ~@
    Deref(Span),             // @ (dereference atom/ref)

    // Literals
    Long(i64, Span),
    Double(f64, Span),
    /// A BigInt or ratio literal, as its canonical printed text (`12N`,
    /// `1/2`).
    BigNum(String, Span),
    String(String, Span),
    Char(char, Span),
    Regex(String, Span),      // #"pattern"
    Symbol(String, Span),
    Keyword(String, Span),
    Bool(bool, Span),
    Nil(Span),

    // End of input
    Eof(Span),
}

impl Token {
    pub fn span(&self) -> Span {
        match self {
            Token::LParen(s) | Token::RParen(s) | Token::LBracket(s) | Token::RBracket(s)
            | Token::LBrace(s) | Token::RBrace(s) | Token::ShorthandFnStart(s)
            | Token::HashSetStart(s) | Token::ReaderDiscard(s) | Token::ReaderCond(s)
            | Token::ReaderCondSplice(s) | Token::VarQuote(s) | Token::Meta(s) | Token::Quote(s)
            | Token::SyntaxQuote(s) | Token::Unquote(s) | Token::UnquoteSplicing(s)
            | Token::Deref(s) | Token::Nil(s) | Token::Eof(s) => *s,
            Token::Long(_, s) | Token::Double(_, s) | Token::BigNum(_, s) | Token::String(_, s) | Token::Char(_, s)
            | Token::Regex(_, s) | Token::Symbol(_, s) | Token::Keyword(_, s) | Token::Bool(_, s)
            | Token::Tag(_, s) | Token::NamespacedMap(_, s) => *s,
        }
    }
}

pub struct Lexer {
    input: Vec<char>,
    position: usize,
    line: usize,      // Current line (1-indexed)
    column: usize,    // Current column (1-indexed)
}

impl Lexer {
    pub fn new(input: &str) -> Self {
        Lexer {
            input: input.chars().collect(),
            position: 0,
            line: 1,
            column: 1,
        }
    }

    fn current_span(&self) -> Span {
        Span::new(self.position, self.position + 1, self.line, self.column)
    }

    fn make_span(&self, start_pos: usize, start_line: usize, start_col: usize) -> Span {
        Span::new(start_pos, self.position, start_line, start_col)
    }

    fn current_char(&self) -> Option<char> {
        if self.position < self.input.len() {
            Some(self.input[self.position])
        } else {
            None
        }
    }

    fn peek_char(&self, offset: usize) -> Option<char> {
        let pos = self.position + offset;
        if pos < self.input.len() {
            Some(self.input[pos])
        } else {
            None
        }
    }

    fn advance(&mut self) {
        if let Some(ch) = self.current_char() {
            self.position += 1;
            if ch == '\n' {
                self.line += 1;
                self.column = 1;
            } else {
                self.column += 1;
            }
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(ch) = self.current_char() {
            if ch.is_whitespace() || ch == ',' {
                self.advance();
            } else {
                break;
            }
        }
    }

    fn skip_comment(&mut self) {
        // Skip ; comments until end of line
        if self.current_char() == Some(';') {
            while let Some(ch) = self.current_char() {
                self.advance();
                if ch == '\n' {
                    break;
                }
            }
        }
    }

    fn read_string(&mut self) -> Result<(String, Span), String> {
        let start_pos = self.position;
        let start_line = self.line;
        let start_col = self.column;

        let mut result = String::new();
        self.advance(); // skip opening "

        while let Some(ch) = self.current_char() {
            if ch == '"' {
                self.advance(); // skip closing "
                let span = self.make_span(start_pos, start_line, start_col);
                return Ok((result, span));
            } else if ch == '\\' {
                self.advance();
                let escaped = self.current_char().ok_or_else(|| format!("{UNTERMINATED} string"))?;
                self.advance();
                match escaped {
                    'n' => result.push('\n'),
                    't' => result.push('\t'),
                    'r' => result.push('\r'),
                    'b' => result.push('\u{0008}'),
                    'f' => result.push('\u{000C}'),
                    '\\' => result.push('\\'),
                    '"' => result.push('"'),
                    'u' => {
                        let unit = self.string_unicode_escape()?;
                        // A surrogate pair written as two escapes, as Java
                        // strings hold such characters: one character.
                        if (0xD800..0xDC00).contains(&unit)
                            && self.current_char() == Some('\\')
                            && self.peek_char(1) == Some('u')
                        {
                            let saved = (self.position, self.line, self.column);
                            self.advance();
                            self.advance();
                            let low = self.string_unicode_escape()?;
                            if (0xDC00..0xE000).contains(&low) {
                                let code = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                                result.push(char::from_u32(code).expect("a surrogate pair is a character"));
                                continue;
                            }
                            (self.position, self.line, self.column) = saved;
                        }
                        let ch = char::from_u32(unit)
                            .ok_or_else(|| format!("Invalid character in string: \\u{unit:04x} is half of a surrogate pair"))?;
                        result.push(ch);
                    }
                    // \0 to \377: octal, up to three digits, as Java's.
                    digit if digit.is_digit(8) => {
                        let mut code = digit.to_digit(8).expect("an octal digit");
                        let mut digits = 1;
                        while digits < 3 {
                            match self.current_char().and_then(|c| c.to_digit(8)) {
                                Some(d) => {
                                    code = code * 8 + d;
                                    digits += 1;
                                    self.advance();
                                }
                                None => break,
                            }
                        }
                        if code > 0o377 {
                            return Err("Octal escape sequence must be in range [0, 377]".to_string());
                        }
                        result.push(char::from_u32(code).expect("an octal escape is a character"));
                    }
                    other => return Err(format!("Unsupported escape character: \\{other}")),
                }
            } else {
                result.push(ch);
                self.advance();
            }
        }

        Err(format!("{UNTERMINATED} string"))
    }

    /// The four hex digits after `\\u` in a string, as a UTF-16 unit.
    fn string_unicode_escape(&mut self) -> Result<u32, String> {
        let mut hex = String::new();
        while hex.len() < 4 {
            match self.current_char() {
                Some(c) if c.is_ascii_hexdigit() => {
                    hex.push(c);
                    self.advance();
                }
                Some(c) => return Err(format!("Invalid digit: {c}, in the unicode escape \\u{hex}")),
                None => return Err(format!("{UNTERMINATED} string")),
            }
        }
        Ok(u32::from_str_radix(&hex, 16).expect("four hex digits"))
    }

    /// Read a Clojure character literal.  The reader consumes one scalar for
    /// ordinary literals and accepts the named whitespace forms plus \uXXXX.
    fn read_char_literal(&mut self) -> Result<(char, Span), String> {
        let start_pos = self.position;
        let start_line = self.line;
        let start_col = self.column;
        self.advance(); // skip the leading backslash

        let first = self.current_char().ok_or_else(|| format!("{UNTERMINATED} character literal"))?;
        let mut spelling = String::new();
        spelling.push(first);
        self.advance();

        // A name or unicode escape has more than one character. Ordinary
        // literals intentionally consume exactly one Unicode scalar, so
        // `\\ab` is read as `\\a` followed by symbol `b`, matching Clojure.
        if first == 'u' || matches!(first, 'n' | 'r' | 's' | 't' | 'b' | 'f' | 'o') {
            while let Some(ch) = self.current_char() {
                if ch.is_whitespace() || matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | '"' | ';' | ',') {
                    break;
                }
                spelling.push(ch);
                self.advance();
            }
        }

        let ch = match spelling.as_str() {
            "newline" => '\n',
            "return" => '\r',
            "space" => ' ',
            "tab" => '\t',
            "backspace" => '\u{0008}',
            "formfeed" => '\u{000C}',
            // \o101 is octal, up to \o377, as Clojure's; \o alone is o.
            value if value.len() > 1 && value.starts_with('o') => {
                let digits = &value[1..];
                if let Some(bad) = digits.chars().find(|c| !c.is_digit(8)) {
                    return Err(format!("Invalid digit: {bad}, in the octal character literal \\{value}"));
                }
                let code = u32::from_str_radix(digits, 8).ok().filter(|code| digits.len() <= 3 && *code <= 0o377);
                let code = code.ok_or_else(|| format!("Octal escape sequence must be in range [0, 377], not \\{value}"))?;
                char::from_u32(code).expect("an octal escape is a character")
            }
            // \u0041 is unicode; \u alone is u.
            value if value.len() > 1 && value.starts_with('u') => {
                let hex = &value[1..];
                if hex.len() != 4 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(format!("Invalid Unicode character literal: \\{}", value));
                }
                let code = u32::from_str_radix(hex, 16).unwrap();
                char::from_u32(code).ok_or_else(|| format!("Invalid Unicode scalar value: \\{}", value))?
            }
            value if value.chars().count() == 1 => value.chars().next().unwrap(),
            value => return Err(format!("Unknown character literal: \\{}", value)),
        };
        Ok((ch, self.make_span(start_pos, start_line, start_col)))
    }

    fn read_regex_literal(&mut self) -> Result<(String, Span), String> {
        let start_pos = self.position;
        let start_line = self.line;
        let start_col = self.column;

        // We are positioned at '#', and caller has verified next is '"'.
        self.advance(); // skip '#'
        self.advance(); // skip opening '"'

        let mut result = String::new();
        while let Some(ch) = self.current_char() {
            if ch == '"' {
                self.advance(); // skip closing '"'
                let span = self.make_span(start_pos, start_line, start_col);
                return Ok((result, span));
            }

            if ch == '\\' {
                // Preserve regex escapes verbatim (except advancing over escaped char).
                result.push('\\');
                self.advance();
                if let Some(next) = self.current_char() {
                    result.push(next);
                    self.advance();
                } else {
                    return Err(format!("{UNTERMINATED} regex literal"));
                }
                continue;
            }

            result.push(ch);
            self.advance();
        }

        Err(format!("{UNTERMINATED} regex literal"))
    }

    /// A number: the whole token, read as Clojure reads it (`number`).
    fn read_number(&mut self) -> Result<Token, String> {
        let (start_pos, start_line, start_col) = (self.position, self.line, self.column);
        let text = self.read_symbol();
        let span = self.make_span(start_pos, start_line, start_col);
        Ok(match number(&text)? {
            Number::Long(n) => Token::Long(n, span),
            Number::Double(d) => Token::Double(d, span),
            Number::Big(text) => Token::BigNum(text, span),
        })
    }

    /// A symbol or keyword's characters, as Clojure reads a token: up to
    /// whitespace, a comma, or a terminating reader character. So `'`, `#`,
    /// `%` and `:` may appear after the first character (`inc'`, `x#`).
    fn read_symbol(&mut self) -> String {
        const TERMINATING: &[char] = &['"', ';', '@', '^', '`', '~', '(', ')', '[', ']', '{', '}', '\\'];
        let mut result = String::new();
        while let Some(ch) = self.current_char() {
            if ch.is_whitespace() || ch == ',' || TERMINATING.contains(&ch) {
                break;
            }
            result.push(ch);
            self.advance();
        }
        result
    }

    pub fn next_token(&mut self) -> Result<Token, String> {
        self.skip_whitespace();

        // Skip comments
        if self.current_char() == Some(';') {
            self.skip_comment();
            return self.next_token();
        }

        match self.current_char() {
            None => {
                let span = self.current_span();
                Ok(Token::Eof(span))
            }

            Some('(') => {
                let span = self.current_span();
                self.advance();
                Ok(Token::LParen(span))
            }
            Some(')') => {
                let span = self.current_span();
                self.advance();
                Ok(Token::RParen(span))
            }
            Some('[') => {
                let span = self.current_span();
                self.advance();
                Ok(Token::LBracket(span))
            }
            Some(']') => {
                let span = self.current_span();
                self.advance();
                Ok(Token::RBracket(span))
            }
            Some('{') => {
                let span = self.current_span();
                self.advance();
                Ok(Token::LBrace(span))
            }
            Some('}') => {
                let span = self.current_span();
                self.advance();
                Ok(Token::RBrace(span))
            }

            Some('#') => {
                // Check for reader macros starting with #
                if self.peek_char(1) == Some('(') {
                    // Shorthand function: #(...)
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip #
                    self.advance(); // skip (
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(Token::ShorthandFnStart(span))
                } else if self.peek_char(1) == Some('{') {
                    // Hash set: #{...}
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip #
                    self.advance(); // skip {
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(Token::HashSetStart(span))
                } else if self.peek_char(1) == Some('_') {
                    // Reader discard: #_form (discard next form)
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip #
                    self.advance(); // skip _
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(Token::ReaderDiscard(span))
                } else if self.peek_char(1) == Some('\'') {
                    // Var quote: #'symbol
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip #
                    self.advance(); // skip '
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(Token::VarQuote(span))
                } else if self.peek_char(1) == Some('#') {
                    // Symbolic values: ##Inf, ##-Inf, ##NaN
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip #
                    self.advance(); // skip #
                    let mut name = String::new();
                    while let Some(ch) = self.peek_char(0) {
                        if ch.is_whitespace() || "()[]{}\",;".contains(ch) {
                            break;
                        }
                        name.push(ch);
                        self.advance();
                    }
                    let value = match name.as_str() {
                        "Inf" => f64::INFINITY,
                        "-Inf" => f64::NEG_INFINITY,
                        "NaN" => f64::NAN,
                        _ => return Err(format!("Invalid symbolic value: ##{name}")),
                    };
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(Token::Double(value, span))
                } else if self.peek_char(1) == Some('"') {
                    // Regex literal: #"pattern"
                    let (pattern, span) = self.read_regex_literal()?;
                    Ok(Token::Regex(pattern, span))
                } else if self.peek_char(1) == Some('?') {
                    // Reader conditional: #?(...) or splicing #?@(...)
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip #
                    self.advance(); // skip ?
                    let splice = self.peek_char(0) == Some('@');
                    if splice {
                        self.advance();
                    }
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(if splice { Token::ReaderCondSplice(span) } else { Token::ReaderCond(span) })
                } else if self.peek_char(1) == Some(':') {
                    // Namespaced map: #:ns{...}, #::{...} or #::alias{...}.
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip #
                    self.advance(); // skip :
                    let mut prefix = String::new();
                    if self.peek_char(0) == Some(':') {
                        prefix.push(':');
                        self.advance();
                    }
                    while let Some(ch) = self.peek_char(0) {
                        if ch.is_whitespace() || "()[]{}\",;".contains(ch) {
                            break;
                        }
                        prefix.push(ch);
                        self.advance();
                    }
                    if prefix.is_empty() {
                        return Err("Namespaced map must specify a namespace".to_string());
                    }
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(Token::NamespacedMap(prefix, span))
                } else if self.peek_char(1).is_some_and(|c| c.is_alphabetic()) {
                    // Tagged literal: #tag form
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip #
                    let mut tag = String::new();
                    while let Some(ch) = self.peek_char(0) {
                        if ch.is_whitespace() || "()[]{}\",;".contains(ch) {
                            break;
                        }
                        tag.push(ch);
                        self.advance();
                    }
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(Token::Tag(tag, span))
                } else {
                    return Err(match self.peek_char(1) {
                        Some('=') => "#= (read-eval) is not supported: read the form, then eval it".to_string(),
                        Some(ch) => format!("No dispatch macro for: {ch}"),
                        None => "EOF while reading a dispatch macro".to_string(),
                    });
                }
            }

            Some('\'') => {
                // Quote: 'x or '(...)
                let span = self.current_span();
                self.advance();
                Ok(Token::Quote(span))
            }

            Some('`') => {
                // Syntax-quote: `x or `(...)
                let span = self.current_span();
                self.advance();
                Ok(Token::SyntaxQuote(span))
            }

            Some('~') => {
                // Check for unquote-splicing ~@ or plain unquote ~
                if self.peek_char(1) == Some('@') {
                    let start_pos = self.position;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance(); // skip ~
                    self.advance(); // skip @
                    let span = self.make_span(start_pos, start_line, start_col);
                    Ok(Token::UnquoteSplicing(span))
                } else {
                    let span = self.current_span();
                    self.advance();
                    Ok(Token::Unquote(span))
                }
            }

            Some('@') => {
                // Deref: @my-atom
                let span = self.current_span();
                self.advance();
                Ok(Token::Deref(span))
            }

            Some('^') => {
                // Metadata: ^:dynamic or ^{:doc "..."}
                let span = self.current_span();
                self.advance();
                Ok(Token::Meta(span))
            }

            Some('"') => {
                let (s, span) = self.read_string()?;
                Ok(Token::String(s, span))
            }

            Some('\\') => {
                let (ch, span) = self.read_char_literal()?;
                Ok(Token::Char(ch, span))
            }

            Some(':') => {
                let start_pos = self.position;
                let start_line = self.line;
                let start_col = self.column;
                self.advance();
                // `::kw` is auto-resolved by the reader: keep one `:` as the
                // marker (see Parser::resolve_keyword).
                let auto_resolved = self.peek_char(0) == Some(':');
                if auto_resolved {
                    self.advance();
                }
                let name = self.read_symbol();
                let keyword = if auto_resolved { format!(":{name}") } else { name };
                let span = self.make_span(start_pos, start_line, start_col);
                Ok(Token::Keyword(keyword, span))
            }

            Some(ch)
                if ch.is_ascii_digit()
                    || (matches!(ch, '-' | '+') && self.peek_char(1).map_or(false, |c| c.is_ascii_digit())) =>
            {
                self.read_number()
            }

            Some(ch) => {
                let start_pos = self.position;
                let start_line = self.line;
                let start_col = self.column;
                let sym = self.read_symbol();
                if sym.is_empty() {
                    // `ch` isn't handled by any earlier dispatch arm and isn't a
                    // valid symbol-start character either, so read_symbol()
                    // consumed nothing. Returning a token here without advancing
                    // would make tokenize()'s loop spin forever re-tokenizing the
                    // same position (e.g. a bare `\` or `|` outside a string).
                    return Err(format!(
                        "Unexpected character '{}' at line {}, column {}",
                        ch, start_line, start_col
                    ));
                }
                let span = self.make_span(start_pos, start_line, start_col);
                match sym.as_str() {
                    "true" => Ok(Token::Bool(true, span)),
                    "false" => Ok(Token::Bool(false, span)),
                    "nil" => Ok(Token::Nil(span)),
                    _ => Ok(Token::Symbol(sym, span)),
                }
            }
        }
    }

    /// Where the lexer is: (line, column), 1-indexed. After a failed
    /// `tokenize`, where the error is.
    pub fn location(&self) -> (usize, usize) {
        (self.line, self.column)
    }

    /// The tokens before the first error, ended by an Eof token, and the
    /// error, if any: reading the forms that come before an error, as a
    /// stream reader reads one form at a time.
    pub fn tokenize_prefix(&mut self) -> (Vec<Token>, Option<String>) {
        let mut tokens = Vec::new();
        loop {
            let start = (self.position, self.line, self.column);
            match self.next_token() {
                Ok(token) => {
                    let is_eof = matches!(token, Token::Eof(_));
                    tokens.push(token);
                    if is_eof {
                        return (tokens, None);
                    }
                }
                Err(e) => {
                    tokens.push(Token::Eof(Span::new(start.0, start.0, start.1, start.2)));
                    return (tokens, Some(e));
                }
            }
        }
    }

    pub fn tokenize(&mut self) -> Result<Vec<Token>, String> {
        let mut tokens = Vec::new();

        loop {
            let token = self.next_token()?;
            let is_eof = matches!(token, Token::Eof(_));
            tokens.push(token);
            if is_eof {
                break;
            }
        }

        Ok(tokens)
    }
}

/// A number as the reader reads it.
#[derive(Debug, PartialEq)]
pub enum Number {
    Long(i64),
    Double(f64),
    /// A BigInt, ratio or BigDecimal, as its text (`12N`, `1/2`, `1.50M`).
    Big(String),
}

/// The number the token `text` is, as Clojure's reader matches a number:
/// decimal, `0x` hex, `0` octal and `NrDIGITS` radix integers, each with an
/// optional `N`; floats with an optional exponent; and ratios. An integer
/// with `N`, or beyond a long, is a BigInt; a ratio is reduced, and is a
/// long when its parts are longs and it divides evenly (`4/2`), a BigInt
/// when it is whole otherwise. A number with `M` (`1.5M`, `1M`, `1e3M`) is a
/// BigDecimal, kept as its text.
pub fn number(text: &str) -> Result<Number, String> {
    let invalid = || format!("Invalid number: {text}");
    let (negative, body) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    // The integer whose magnitude is `digits` in `radix`; a BigInt when
    // `big` (an `N` literal) or when it does not fit a long.
    let integer = |digits: &str, radix: u32, big: bool| {
        if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
            return Err(invalid());
        }
        let magnitude = BigInt::parse_bytes(digits.as_bytes(), radix).ok_or_else(invalid)?;
        Ok(integral(if negative { -magnitude } else { magnitude }, big))
    };
    if let Some((numerator, denominator)) = body.split_once('/') {
        if !digits(numerator) || !digits(denominator) {
            return Err(invalid());
        }
        let n = BigInt::parse_bytes(numerator.as_bytes(), 10).ok_or_else(invalid)?;
        let d = BigInt::parse_bytes(denominator.as_bytes(), 10).ok_or_else(invalid)?;
        return ratio(if negative { -n } else { n }, d).ok_or_else(|| format!("{text}: Divide by zero"));
    }
    let (body, big) = match body.strip_suffix('N') {
        Some(whole) => (whole, true),
        None => (body, false),
    };
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        return integer(hex, 16, big);
    }
    if let Some((base, rest)) = body.split_once(['r', 'R']) {
        return match base.parse::<u32>() {
            Ok(base_number @ 2..=36) if digits(base) && !base.starts_with('0') => integer(rest, base_number, big),
            _ => Err(invalid()),
        };
    }
    if digits(body) {
        if body.len() > 1 && body.starts_with('0') {
            return integer(&body[1..], 8, big);
        }
        return integer(body, 10, big);
    }
    if big {
        return Err(invalid());
    }
    let float = body.strip_suffix('M').unwrap_or(body);
    let (mantissa, exponent) = match float.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (float, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let exponent_ok = exponent.map_or(true, |e| digits(e.strip_prefix(['-', '+']).unwrap_or(e)));
    if !digits(whole) || !(fraction.is_empty() || digits(fraction)) || !exponent_ok {
        return Err(invalid());
    }
    if float.len() != body.len() {
        // As Java reads it: its digits and scale are the literal's.
        return Ok(Number::Big(text.strip_prefix('+').unwrap_or(text).to_string()));
    }
    text.parse::<f64>().map(Number::Double).map_err(|_| invalid())
}

/// `n` as a number: a long when it fits and is not marked `big`, else a
/// BigInt.
fn integral(n: BigInt, big: bool) -> Number {
    match n.to_i64() {
        Some(long) if !big => Number::Long(long),
        _ => Number::Big(format!("{n}N")),
    }
}

/// `n/d` as Clojure's reader gives it (`Numbers.divide` of the parts):
/// None when `d` is zero. Parts that are both longs divide as longs, so a
/// whole quotient is a long; otherwise a whole quotient is a BigInt. A
/// fraction is reduced, its sign on the numerator.
fn ratio(n: BigInt, d: BigInt) -> Option<Number> {
    if d.is_zero() {
        return None;
    }
    let longs = n.to_i64().is_some() && d.to_i64().is_some();
    let gcd = n.gcd(&d);
    let (mut n, mut d) = (n / &gcd, d / &gcd);
    if d.is_negative() {
        (n, d) = (-n, -d);
    }
    Some(if d.is_one() { integral(n, !longs) } else { Number::Big(format!("{n}/{d}")) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers_as_clojure_does() {
        let long = |n| Ok(Number::Long(n));
        assert_eq!(number("42"), long(42));
        assert_eq!(number("-42"), long(-42));
        assert_eq!(number("+42"), long(42));
        assert_eq!(number("0x1F"), long(31));
        assert_eq!(number("-0xff"), long(-255));
        assert_eq!(number("017"), long(15));
        assert_eq!(number("2r101"), long(5));
        assert_eq!(number("36rZZ"), long(1295));
        assert_eq!(number("4/2"), long(2));
        assert_eq!(number("-9223372036854775808"), long(i64::MIN));
        assert_eq!(number("1.5"), Ok(Number::Double(1.5)));
        assert_eq!(number("1."), Ok(Number::Double(1.0)));
        assert_eq!(number("1e3"), Ok(Number::Double(1000.0)));
        assert_eq!(number("-2.5E-1"), Ok(Number::Double(-0.25)));
    }

    #[test]
    fn reads_bigints_and_ratios_as_clojure_does() {
        let big = |t: &str| Ok(Number::Big(t.to_string()));
        assert_eq!(number("1N"), big("1N"));
        assert_eq!(number("-0N"), big("0N"));
        assert_eq!(number("0x10N"), big("16N"));
        assert_eq!(number("2r101N"), big("5N"));
        assert_eq!(number("017N"), big("15N"));
        assert_eq!(number("9223372036854775808"), big("9223372036854775808N"));
        assert_eq!(number("-9223372036854775809"), big("-9223372036854775809N"));
        assert_eq!(number("0x10000000000000000"), big("18446744073709551616N"));
        assert_eq!(number("1/2"), big("1/2"));
        assert_eq!(number("-3/6"), big("-1/2"));
        assert_eq!(number("+2/4"), big("1/2"));
        assert_eq!(number("6/3"), Ok(Number::Long(2)));
        assert_eq!(number("-0/5"), Ok(Number::Long(0)));
        assert_eq!(number("99999999999999999998/2"), big("49999999999999999999N"));
        assert_eq!(number("20000000000000000000/10000000000000000000"), big("2N"));
        assert_eq!(number("3/99999999999999999999"), big("1/33333333333333333333"));
        assert_eq!(number("007/2"), big("7/2"));
    }

    #[test]
    fn reads_bigdecimals_as_their_text() {
        for (text, read) in [("1.5M", "1.5M"), ("1M", "1M"), ("-1.50M", "-1.50M"), ("+2e3M", "2e3M")] {
            assert_eq!(number(text), Ok(Number::Big(read.to_string())), "{text}");
        }
    }

    #[test]
    fn rejects_what_is_not_a_number() {
        for invalid in ["1abc", "08", "0x", "1r5", "37r1", "1.2.3", "1e", "1/x"] {
            assert_eq!(number(invalid), Err(format!("Invalid number: {invalid}")), "{invalid}");
        }
        assert!(number("1/0").unwrap_err().contains("Divide by zero"));
        for invalid in ["1.5N", "0x1G", "2r2", "1N/2", "0x1M", "1/2M", "1.5MM"] {
            assert_eq!(number(invalid), Err(format!("Invalid number: {invalid}")), "{invalid}");
        }
    }

    #[test]
    fn test_simple_tokens() {
        let mut lexer = Lexer::new("() [] {}");
        let tokens = lexer.tokenize().unwrap();
        assert_eq!(tokens.len(), 7);
        assert!(matches!(tokens[0], Token::LParen(_)));
        assert!(matches!(tokens[1], Token::RParen(_)));
        assert!(matches!(tokens[2], Token::LBracket(_)));
        assert!(matches!(tokens[3], Token::RBracket(_)));
        assert!(matches!(tokens[4], Token::LBrace(_)));
        assert!(matches!(tokens[5], Token::RBrace(_)));
        assert!(matches!(tokens[6], Token::Eof(_)));
    }

    #[test]
    fn test_numbers() {
        let mut lexer = Lexer::new("42 3.14 -10");
        let tokens = lexer.tokenize().unwrap();
        assert!(matches!(tokens[0], Token::Long(42, _)));
        assert!(matches!(tokens[1], Token::Double(v, _) if (v - 3.14).abs() < 0.001));
        assert!(matches!(tokens[2], Token::Long(-10, _)));
    }

    #[test]
    fn test_symbols() {
        let mut lexer = Lexer::new("defn + my-var?");
        let tokens = lexer.tokenize().unwrap();
        assert!(matches!(&tokens[0], Token::Symbol(s, _) if s == "defn"));
        assert!(matches!(&tokens[1], Token::Symbol(s, _) if s == "+"));
        assert!(matches!(&tokens[2], Token::Symbol(s, _) if s == "my-var?"));
    }

    #[test]
    fn symbols_read_to_the_end_of_the_token_as_clojure() {
        // `'`, `#`, `%` and `:` may follow a symbol's first character; a
        // terminating character or a comma ends it.
        let tokens = Lexer::new("inc' +' a'b x# a:b p%,q (f@g) :k' s\"t\"").tokenize().unwrap();
        let names: Vec<String> = tokens
            .iter()
            .filter_map(|t| match t {
                Token::Symbol(s, _) | Token::Keyword(s, _) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["inc'", "+'", "a'b", "x#", "a:b", "p%", "q", "f", "g", "k'", "s"]);
    }

    #[test]
    fn test_keywords() {
        let mut lexer = Lexer::new(":name :type");
        let tokens = lexer.tokenize().unwrap();
        assert!(matches!(&tokens[0], Token::Keyword(k, _) if k == "name"));
        assert!(matches!(&tokens[1], Token::Keyword(k, _) if k == "type"));
    }

    #[test]
    fn test_strings() {
        let mut lexer = Lexer::new(r#""hello" "world\n""#);
        let tokens = lexer.tokenize().unwrap();
        assert!(matches!(&tokens[0], Token::String(s, _) if s == "hello"));
        assert!(matches!(&tokens[1], Token::String(s, _) if s == "world\n"));
    }

    /// The string a string literal's text reads as.
    fn string(text: &str) -> Result<String, String> {
        match Lexer::new(text).tokenize()?.first() {
            Some(Token::String(s, _)) => Ok(s.clone()),
            other => panic!("not a string: {other:?}"),
        }
    }

    #[test]
    fn string_escapes_are_javas() {
        assert_eq!(string(r#""a\tb\nc\rd\\e\"f""#).unwrap(), "a\tb\nc\rd\\e\"f");
        assert_eq!(string(r#""\b\f""#).unwrap(), "\u{8}\u{c}");
        assert_eq!(string(r#""café A""#).unwrap(), "café A");
        // A character past the BMP, written as Java writes it: two escapes.
        assert_eq!(string(r#""😀""#).unwrap(), "😀");
        assert_eq!(string(r#""\101\0\7\377""#).unwrap(), "A\u{0}\u{7}\u{ff}");
        // Octal takes at most three digits: \1012 is \101 then 2.
        assert_eq!(string(r#""\1012""#).unwrap(), "A2");
    }

    #[test]
    fn bad_string_escapes_are_errors() {
        assert_eq!(string(r#""\q""#).unwrap_err(), r"Unsupported escape character: \q");
        assert!(string(r#""\u00g1""#).unwrap_err().contains("Invalid digit: g"));
        assert!(string(r#""\400""#).unwrap_err().contains("Octal escape sequence must be in range [0, 377]"));
        assert!(string(r#""\uD83D""#).unwrap_err().contains("surrogate"));
    }

    #[test]
    fn test_character_literals() {
        let mut lexer = Lexer::new(r#"\a \space \newline \u03BB"#);
        let tokens = lexer.tokenize().unwrap();
        assert!(matches!(tokens[0], Token::Char('a', _)));
        assert!(matches!(tokens[1], Token::Char(' ', _)));
        assert!(matches!(tokens[2], Token::Char('\n', _)));
        assert!(matches!(tokens[3], Token::Char('λ', _)));
    }

    #[test]
    fn octal_and_lone_letter_characters_read_as_clojure() {
        let tokens = Lexer::new(r#"\o \u \o101 \o7 \o377"#).tokenize().unwrap();
        let chars: Vec<char> = tokens.iter().filter_map(|t| if let Token::Char(c, _) = t { Some(*c) } else { None }).collect();
        assert_eq!(chars, vec!['o', 'u', 'A', '\u{7}', '\u{FF}']);
    }

    #[test]
    fn test_invalid_character_literal_is_rejected() {
        assert!(Lexer::new(r#"\unknown"#).tokenize().is_err());
        assert!(Lexer::new(r#"\uD800"#).tokenize().is_err());
        assert!(Lexer::new(r#"\o400"#).tokenize().is_err());
        assert!(Lexer::new(r#"\o18"#).tokenize().is_err());
    }

    #[test]
    fn test_reader_discard_token() {
        let mut lexer = Lexer::new("#_ 42");
        let tokens = lexer.tokenize().unwrap();
        assert!(matches!(tokens[0], Token::ReaderDiscard(_)));
        assert!(matches!(tokens[1], Token::Long(42, _)));
    }

    #[test]
    fn test_regex_literal_token() {
        let mut lexer = Lexer::new(r#"#"\d+\s\w""#);
        let tokens = lexer.tokenize().unwrap();
        assert!(matches!(&tokens[0], Token::Regex(s, _) if s == r#"\d+\s\w"#));
    }
}
