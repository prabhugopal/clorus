/// Lexer/Tokenizer for Clojure-like syntax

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
            Token::Long(_, s) | Token::Double(_, s) | Token::String(_, s) | Token::Char(_, s)
            | Token::Regex(_, s) | Token::Symbol(_, s) | Token::Keyword(_, s) | Token::Bool(_, s)
            | Token::Tag(_, s) => *s,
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
                if let Some(escaped) = self.current_char() {
                    match escaped {
                        'n' => result.push('\n'),
                        't' => result.push('\t'),
                        'r' => result.push('\r'),
                        '\\' => result.push('\\'),
                        '"' => result.push('"'),
                        _ => {
                            result.push('\\');
                            result.push(escaped);
                        }
                    }
                    self.advance();
                }
            } else {
                result.push(ch);
                self.advance();
            }
        }

        Err(format!("{UNTERMINATED} string"))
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
            "o" => return Err("Octal character literals are not supported; use \\uXXXX".to_string()),
            value if value.starts_with('u') => {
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

    fn read_number(&mut self) -> Token {
        let start_pos = self.position;
        let start_line = self.line;
        let start_col = self.column;

        let mut num_str = String::new();
        let mut has_decimal = false;

        // Handle negative numbers
        if self.current_char() == Some('-') {
            num_str.push('-');
            self.advance();
        }

        // Check for hexadecimal (0x...)
        if self.current_char() == Some('0') && self.peek_char(1) == Some('x') {
            self.advance(); // skip '0'
            self.advance(); // skip 'x'

            let mut hex_str = String::new();
            while let Some(ch) = self.current_char() {
                if ch.is_ascii_hexdigit() {
                    hex_str.push(ch);
                    self.advance();
                } else {
                    break;
                }
            }

            let span = self.make_span(start_pos, start_line, start_col);

            if hex_str.is_empty() {
                return Token::Long(0, span);
            }

            // Parse hex string to i64
            if let Ok(value) = i64::from_str_radix(&hex_str, 16) {
                return Token::Long(value, span);
            } else {
                return Token::Long(0, span); // Fallback on overflow
            }
        }

        // Read digits and decimal point
        while let Some(ch) = self.current_char() {
            if ch.is_ascii_digit() {
                num_str.push(ch);
                self.advance();
            } else if ch == '.' {
                has_decimal = true;
                num_str.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        // Check for scientific notation (e.g., 1e6, 3.14e-2)
        if let Some('e') | Some('E') = self.current_char() {
            has_decimal = true;  // Scientific notation is always a double
            num_str.push('e');
            self.advance();

            // Handle optional +/- after 'e'
            if let Some('+') | Some('-') = self.current_char() {
                num_str.push(self.current_char().unwrap());
                self.advance();
            }

            // Read exponent digits
            while let Some(ch) = self.current_char() {
                if ch.is_ascii_digit() {
                    num_str.push(ch);
                    self.advance();
                } else {
                    break;
                }
            }
        }

        let span = self.make_span(start_pos, start_line, start_col);

        // Parse as Long or Double based on presence of decimal point/exponent
        if has_decimal {
            let value = num_str.parse().unwrap_or(0.0);
            Token::Double(value, span)
        } else {
            let value = num_str.parse().unwrap_or(0);
            Token::Long(value, span)
        }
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
                    return Err(format!("Unsupported reader macro: #{:?}", self.peek_char(1)));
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

            Some(ch) if ch.is_ascii_digit() || (ch == '-' && self.peek_char(1).map_or(false, |c| c.is_ascii_digit())) => {
                Ok(self.read_number())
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn test_invalid_character_literal_is_rejected() {
        assert!(Lexer::new(r#"\unknown"#).tokenize().is_err());
        assert!(Lexer::new(r#"\uD800"#).tokenize().is_err());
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
