//! Small shared JavaScript lexical state machine used by the citation
//! anchor scanners and the Express adapter.
//!
//! It tracks enough of the previous-token context to distinguish a regex
//! literal from a division operator without a full parser. In particular:
//!
//! - postfix `++`/`--` end an expression, so a following `/` is division;
//! - `)` closing a control header (`if (x)`, `while (x)`, `for (...)`,
//!   `with (...)`, `switch (...)`, `catch (...)`) starts a statement, so a
//!   following `/` is a regex literal;
//! - `}` closing a statement block starts a statement (regex allowed), while
//!   `}` closing an object/arrow-block expression ends an expression
//!   (division);
//! - identifiers/keywords, numbers, strings/templates, and regex literals end
//!   an expression otherwise; operators and statement boundaries allow a
//!   regex literal.
//!
//! Callers handle comments and string/template/regex literal bytes
//! themselves (so they can mask or record spans) and call the tracker hooks
//! below, or call [`consume_js_code_token`] for ordinary code tokens.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prev {
    Start,
    Operator,
    KeywordExpr,
    KeywordBlock,
    KeywordControl,
    ExprEnd,
    Postfix,
    ExprClose,
    ControlClose,
    BlockClose,
    StatementColon,
    StatementBoundary,
    Dot,
    Arrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BraceKind {
    Block,
    Expr,
}

/// Previous-token state for JavaScript regex-vs-division decisions.
#[derive(Debug, Clone)]
pub(crate) struct JsLexTracker {
    prev: Prev,
    parens_control: Vec<bool>,
    braces: Vec<BraceKind>,
    pending_control: bool,
    awaiting_statement_label: bool,
    ternary_depth: usize,
}

impl JsLexTracker {
    pub(crate) fn new() -> Self {
        Self {
            prev: Prev::Start,
            parens_control: Vec::new(),
            braces: Vec::new(),
            pending_control: false,
            awaiting_statement_label: false,
            ternary_depth: 0,
        }
    }

    /// Whether a `/` at the current position starts a regex literal rather
    /// than a division operator.
    pub(crate) fn regex_allowed(&self) -> bool {
        matches!(
            self.prev,
            Prev::Start
                | Prev::Operator
                | Prev::KeywordExpr
                | Prev::KeywordBlock
                | Prev::ControlClose
                | Prev::BlockClose
                | Prev::StatementColon
                | Prev::StatementBoundary
                | Prev::Arrow
        )
    }

    /// Whether the previous token ends an expression (so postfix `++`/`--`
    /// attaches to it rather than being prefix).
    pub(crate) fn ends_expression(&self) -> bool {
        matches!(
            self.prev,
            Prev::ExprEnd | Prev::Postfix | Prev::ExprClose | Prev::Dot
        )
    }

    pub(crate) fn on_identifier(&mut self, word: &str) {
        self.pending_control = false;
        if self.awaiting_statement_label {
            // `break label;` / `continue label;`: the label identifier keeps
            // the statement boundary context.
            self.awaiting_statement_label = false;
            self.prev = Prev::StatementBoundary;
            return;
        }
        self.prev = match word {
            "if" | "while" | "for" | "with" | "switch" | "catch" => {
                self.pending_control = true;
                Prev::KeywordControl
            }
            "else" | "do" | "try" | "finally" => Prev::KeywordBlock,
            "break" | "continue" => {
                self.awaiting_statement_label = true;
                Prev::StatementBoundary
            }
            "debugger" => Prev::StatementBoundary,
            "return" | "throw" | "yield" | "typeof" | "instanceof" | "in" | "of" | "new"
            | "delete" | "void" | "await" | "case" | "default" => Prev::KeywordExpr,
            "this" | "true" | "false" | "null" | "super" | "undefined" => Prev::ExprEnd,
            _ => Prev::ExprEnd,
        };
    }

    pub(crate) fn on_line_break(&mut self) {
        // A line terminator after `break`/`continue` ends the statement before
        // an optional label (ASI); keep the statement-boundary context.
        self.awaiting_statement_label = false;
    }

    pub(crate) fn on_question(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.ternary_depth = self.ternary_depth.saturating_add(1);
        self.prev = Prev::Operator;
    }

    pub(crate) fn on_colon(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        if self.ternary_depth > 0 {
            self.ternary_depth -= 1;
            self.prev = Prev::Operator;
        } else if matches!(self.braces.last(), Some(BraceKind::Expr)) {
            // Object-literal property colon.
            self.prev = Prev::Operator;
        } else {
            // Label or switch `case`/`default` colon in block/top-level
            // context: the following statement may be a regex or block.
            self.prev = Prev::StatementColon;
        }
    }

    pub(crate) fn on_number(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = Prev::ExprEnd;
    }

    /// A string, template literal, or regex literal token.
    pub(crate) fn on_literal(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = Prev::ExprEnd;
    }

    pub(crate) fn on_open_paren(&mut self) {
        let control = self.pending_control;
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.parens_control.push(control);
        self.prev = Prev::Operator;
    }

    pub(crate) fn on_close_paren(&mut self) {
        let control = self.parens_control.pop().unwrap_or(false);
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = if control {
            Prev::ControlClose
        } else {
            Prev::ExprClose
        };
    }

    pub(crate) fn on_open_bracket(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = Prev::Operator;
    }

    pub(crate) fn on_close_bracket(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = Prev::ExprEnd;
    }

    pub(crate) fn on_open_brace(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        let kind = match self.prev {
            Prev::Start
            | Prev::KeywordBlock
            | Prev::ControlClose
            | Prev::BlockClose
            | Prev::StatementColon
            | Prev::StatementBoundary
            | Prev::ExprClose
            | Prev::ExprEnd
            | Prev::Postfix
            | Prev::Dot
            | Prev::Arrow => BraceKind::Block,
            Prev::Operator | Prev::KeywordExpr | Prev::KeywordControl => BraceKind::Expr,
        };
        self.braces.push(kind);
        self.prev = Prev::Operator;
    }

    pub(crate) fn on_close_brace(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        let kind = self.braces.pop().unwrap_or(BraceKind::Block);
        self.prev = match kind {
            BraceKind::Block => Prev::BlockClose,
            BraceKind::Expr => Prev::ExprClose,
        };
    }

    pub(crate) fn on_dot(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = Prev::Dot;
    }

    pub(crate) fn on_operator(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = Prev::Operator;
    }

    pub(crate) fn on_arrow(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = Prev::Arrow;
    }

    pub(crate) fn on_semicolon(&mut self) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = Prev::Start;
    }

    /// `++` or `--`; `postfix` is true when it follows an expression and
    /// therefore ends one (a following `/` is division).
    pub(crate) fn on_incdec(&mut self, postfix: bool) {
        self.pending_control = false;
        self.awaiting_statement_label = false;
        self.prev = if postfix {
            Prev::Postfix
        } else {
            Prev::Operator
        };
    }

    /// Consume one ordinary JavaScript code token at `idx` (whitespace is
    /// skipped, identifiers/numbers are scanned whole, operators and
    /// punctuation update the tracker) and return the next byte index.
    pub(crate) fn consume_token(&mut self, source: &str, idx: usize) -> usize {
        consume_js_code_token(source, idx, self)
    }
}

fn is_js_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_js_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn next_char_boundary(text: &str, idx: usize) -> usize {
    idx + text[idx..].chars().next().map_or(1, char::len_utf8)
}

/// Consume one ordinary JavaScript code token at `idx` and update `tracker`.
///
/// Callers handle comments and string/template/regex literals before calling
/// this; this consumes whitespace, identifiers, numbers, and punctuation or
/// operators (including `++`/`--` and `=>`).
pub(crate) fn consume_js_code_token(source: &str, idx: usize, tracker: &mut JsLexTracker) -> usize {
    let bytes = source.as_bytes();
    if idx >= bytes.len() {
        return bytes.len();
    }
    let byte = bytes[idx];
    if byte.is_ascii_whitespace() {
        let mut i = idx + 1;
        let mut line_break = matches!(byte, b'\n' | b'\r');
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            line_break |= matches!(bytes[i], b'\n' | b'\r');
            i += 1;
        }
        if line_break {
            tracker.on_line_break();
        }
        return i;
    }
    if is_js_ident_start(byte) {
        let start = idx;
        let mut i = idx + 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        tracker.on_identifier(&source[start..i]);
        return i;
    }
    if byte.is_ascii_digit() {
        let mut i = idx + 1;
        while i < bytes.len() {
            let b = bytes[i];
            let exponent_sign = (b == b'+' || b == b'-')
                && matches!(bytes.get(i.wrapping_sub(1)), Some(b'e' | b'E'));
            if b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || exponent_sign {
                i += 1;
            } else {
                break;
            }
        }
        tracker.on_number();
        return i;
    }
    match byte {
        b'"' => {
            // Callers normally skip string literals first, but keep a
            // conservative fallback so token consumption always advances.
            let mut i = idx + 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'\n' => break,
                    b'"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            tracker.on_literal();
            i.min(bytes.len())
        }
        b'\'' => {
            let mut i = idx + 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'\n' => break,
                    b'\'' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            tracker.on_literal();
            i.min(bytes.len())
        }
        b'`' => {
            let mut i = idx + 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'`' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            tracker.on_literal();
            i.min(bytes.len())
        }
        b'+' | b'-' if bytes.get(idx + 1) == Some(&byte) => {
            let postfix = tracker.ends_expression();
            tracker.on_incdec(postfix);
            idx + 2
        }
        b'=' if bytes.get(idx + 1) == Some(&b'>') => {
            tracker.on_arrow();
            idx + 2
        }
        b'(' => {
            tracker.on_open_paren();
            idx + 1
        }
        b')' => {
            tracker.on_close_paren();
            idx + 1
        }
        b'[' => {
            tracker.on_open_bracket();
            idx + 1
        }
        b']' => {
            tracker.on_close_bracket();
            idx + 1
        }
        b'{' => {
            tracker.on_open_brace();
            idx + 1
        }
        b'}' => {
            tracker.on_close_brace();
            idx + 1
        }
        b'.' if source.get(idx..idx + 3) == Some("...") => {
            tracker.on_operator();
            idx + 3
        }
        b'.' => {
            tracker.on_dot();
            idx + 1
        }
        b':' => {
            tracker.on_colon();
            idx + 1
        }
        b'?' if bytes.get(idx + 1) == Some(&b'?') => {
            tracker.on_operator();
            idx + 2
        }
        b'?' if bytes.get(idx + 1) == Some(&b'.') => {
            tracker.on_dot();
            idx + 2
        }
        b'?' => {
            tracker.on_question();
            idx + 1
        }
        b';' => {
            tracker.on_semicolon();
            idx + 1
        }
        _ => {
            tracker.on_operator();
            if byte.is_ascii() {
                idx + 1
            } else {
                next_char_boundary(source, idx)
            }
        }
    }
}
