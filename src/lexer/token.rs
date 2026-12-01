use logos::{Lexer, Logos, Skip};
use std::fmt;

use super::error::LexError;

fn skip_block_comment<'s>(lex: &mut Lexer<'s, Token<'s>>) -> Skip {
    let remainder = lex.remainder();
    if let Some(end) = remainder.find("*/") {
        lex.bump(end + 2);
    } else {
        lex.bump(remainder.len());
    }
    Skip
}

fn lex_doc_comment<'s>(lex: &mut Lexer<'s, Token<'s>>) -> Result<&'s str, LexError> {
    let remainder = lex.remainder();
    if let Some(end) = remainder.find("*/") {
        let total_len = end + 2;
        let start = lex.span().start;
        let full_len = lex.span().len() + total_len;
        lex.bump(total_len);
        Ok(&lex.source()[start..start + full_len])
    } else {
        lex.bump(remainder.len());
        Err(LexError::UnterminatedComment)
    }
}

fn err_unterminated_single_quote<'s>(_lex: &mut Lexer<'s, Token<'s>>) -> Result<(), LexError> {
    Err(LexError::UnterminatedString)
}

fn err_unterminated_double_quote<'s>(_lex: &mut Lexer<'s, Token<'s>>) -> Result<(), LexError> {
    Err(LexError::UnterminatedString)
}

fn err_unterminated_backtick<'s>(_lex: &mut Lexer<'s, Token<'s>>) -> Result<(), LexError> {
    Err(LexError::UnterminatedString)
}

fn err_invalid_numeric<'s>(lex: &mut Lexer<'s, Token<'s>>) -> Result<(), LexError> {
    let slice = lex.slice();
    if slice.ends_with('_') || slice.ends_with('.') {
        Err(LexError::InvalidNumericLiteral(
            "Numeric literal cannot end with a separator or decimal point.".to_string(),
        ))
    } else {
        Err(LexError::InvalidNumericLiteral(
            "SyntaxError: invalid syntax.".to_string(),
        ))
    }
}

fn err_invalid_variable<'s>(_lex: &mut Lexer<'s, Token<'s>>) -> Result<(), LexError> {
    Err(LexError::InvalidVariableIdentifier(
        "Variable names must start with a letter or underscore, followed by alphanumeric characters (e.g., $varName)."
            .to_string(),
    ))
}

/// Strongly-typed deterministic finite automaton (DFA) token enumeration.
///
/// Designed with zero-copy string slicing referencing the source buffer lifetime `'s`.
#[derive(Logos, Debug, PartialEq, Clone)]
#[logos(error = LexError)]
#[logos(skip r"[ \t\r\n\f]+")]
#[logos(skip(r"//[^\r\n]*", allow_greedy = true))]
pub enum Token<'s> {
    // -------------------------------------------------------------------------
    // Comments
    // -------------------------------------------------------------------------
    #[token("/**", lex_doc_comment)]
    DocComment(&'s str),

    #[token("/*", skip_block_comment)]
    BlockComment,

    // -------------------------------------------------------------------------
    // PHP Tags
    // -------------------------------------------------------------------------
    #[token("<?php")]
    PhpOpen,

    #[token("<?=")]
    PhpEchoOpen,

    #[token("<?")]
    PhpShortOpen,

    #[token("?>")]
    PhpClose,

    // -------------------------------------------------------------------------
    // Variables & Identifiers
    // -------------------------------------------------------------------------
    #[regex(r"\$[a-zA-Z_\x7f-\xff][a-zA-Z0-9_\x7f-\xff]*", |lex| lex.slice())]
    Variable(&'s str),

    #[regex(r"\$\$[a-zA-Z0-9_\x7f-\xff\$]*|\$[0-9][a-zA-Z0-9_\x7f-\xff]*|\$", err_invalid_variable)]
    InvalidVariable,

    // -------------------------------------------------------------------------
    // Specific Language Keywords
    // -------------------------------------------------------------------------
    // Functions & Closures
    #[token("fn")]
    Fn,

    #[token("function")]
    Function,

    // Control Flow
    #[token("if")]
    If,

    #[token("else")]
    Else,

    #[token("elseif")]
    Elseif,

    #[token("while")]
    While,

    #[token("do")]
    Do,

    #[token("for")]
    For,

    #[token("foreach")]
    Foreach,

    #[token("as")]
    As,

    #[token("in")]
    In,

    #[token("loop")]
    Loop,

    #[token("break")]
    Break,

    #[token("continue")]
    Continue,

    #[token("switch")]
    Switch,

    #[token("case")]
    Case,

    #[token("default")]
    Default,

    #[token("match")]
    Match,

    #[token("return")]
    Return,

    #[token("echo")]
    Echo,

    #[token("yield")]
    Yield,

    #[token("from")]
    From,

    #[token("goto")]
    Goto,

    // OOP, Classes & Visibility
    #[token("class")]
    Class,

    #[token("interface")]
    Interface,

    #[token("trait")]
    Trait,

    #[token("enum")]
    Enum,

    #[token("extends")]
    Extends,

    #[token("implements")]
    Implements,

    #[token("public")]
    Public,

    #[token("protected")]
    Protected,

    #[token("private")]
    Private,

    #[token("static")]
    Static,

    #[token("abstract")]
    Abstract,

    #[token("final")]
    Final,

    #[token("readonly")]
    Readonly,

    #[token("shared")]
    Shared,

    #[token("const")]
    Const,

    #[token("new")]
    New,

    #[token("clone")]
    Clone,

    #[token("instanceof")]
    Instanceof,

    #[token("insteadof")]
    Insteadof,

    // Namespaces & Imports
    #[token("namespace")]
    Namespace,

    #[token("use")]
    Use,

    #[token("import")]
    Import,

    #[token("declare")]
    Declare,

    #[token("global")]
    Global,

    // Language Constructs & Intrinsics
    #[token("isset")]
    Isset,

    #[token("empty")]
    Empty,

    #[token("unset")]
    Unset,

    #[token("exit")]
    Exit,

    #[token("die")]
    Die,

    // Exception Handling
    #[token("try")]
    Try,

    #[token("catch")]
    Catch,

    #[token("finally")]
    Finally,

    #[token("throw")]
    Throw,

    // Asynchronous & Architecture Specific Keywords
    #[token("async")]
    Async,

    #[token("await")]
    Await,

    #[token("defer")]
    Defer,

    // Logical Word Operators
    #[token("and")]
    And,

    #[token("or")]
    Or,

    #[token("xor")]
    Xor,

    // Literals (Keywords - Strictly Lowercase)
    #[token("true")]
    True,

    #[token("false")]
    False,

    #[token("null")]
    Null,

    // -------------------------------------------------------------------------
    // Type Keywords (Strictly Lowercase Primitives: string, bool, int, float)
    // Note: 'Int::' and 'Float::' are supporting classes, not base datatypes;
    // base types 'int', 'float', 'string', 'bool' are primitives.
    // -------------------------------------------------------------------------
    #[token("string")]
    TypeString,

    #[token("bytes")]
    #[token("byte")]
    TypeBytes,

    #[token("rune")]
    TypeRune,

    #[token("int")]
    TypeInt,

    #[token("float")]
    TypeFloat,

    #[token("bool")]
    TypeBool,

    #[token("void")]
    TypeVoid,

    #[token("mixed")]
    TypeMixed,

    #[token("callable")]
    TypeCallable,

    #[token("array")]
    TypeArray,

    #[token("object")]
    TypeObject,

    #[token("iterable")]
    TypeIterable,

    #[token("never")]
    TypeNever,

    #[token("list")]
    TypeList,

    #[token("dict")]
    TypeDict,

    #[token("set")]
    TypeSet,

    #[token("hashmap")]
    TypeHashMap,

    // -------------------------------------------------------------------------
    // Magic Constants (Case-Insensitive compile-time / scope metadata)
    // -------------------------------------------------------------------------
    #[regex(r"(?i:__line__)")]
    MagicLine,

    #[regex(r"(?i:__file__)")]
    MagicFile,

    #[regex(r"(?i:__dir__)")]
    MagicDir,

    #[regex(r"(?i:__function__)")]
    MagicFunction,

    #[regex(r"(?i:__class__)")]
    MagicClass,

    #[regex(r"(?i:__method__)")]
    MagicMethod,

    #[regex(r"(?i:__trait__)")]
    MagicTrait,

    #[regex(r"(?i:__namespace__)")]
    MagicNamespace,

    // -------------------------------------------------------------------------
    // Identifiers (Fallback after keywords)
    // -------------------------------------------------------------------------
    #[regex(r"[a-zA-Z_\x7f-\xff][a-zA-Z0-9_\x7f-\xff]*", |lex| lex.slice())]
    Ident(&'s str),

    // -------------------------------------------------------------------------
    // Numeric Literals (Zero-Copy Slicing & Strict Lexical Validation)
    // -------------------------------------------------------------------------
    // Valid Floats (e.g., 3.14, 1.0e10, 1.5e-3, 0.5)
    #[regex(r"[0-9]+(_[0-9]+)*\.[0-9]+(_[0-9]+)*([eE][+-]?[0-9]+(_[0-9]+)*)?|[0-9]+(_[0-9]+)*[eE][+-]?[0-9]+(_[0-9]+)*", |lex| lex.slice())]
    FloatLiteral(&'s str),

    // Hexadecimal integers (e.g. 0x1A_3F)
    #[regex(r"0[xX][0-9a-fA-F]+(_[0-9a-fA-F]+)*", |lex| lex.slice())]
    // Binary integers (e.g. 0b1010_0101)
    #[regex(r"0[bB][01]+(_[01]+)*", |lex| lex.slice())]
    // Octal integers (e.g. 0o755)
    #[regex(r"0[oO][0-7]+(_[0-7]+)*", |lex| lex.slice())]
    // Standard decimal integers (e.g. 100, 1_000_000)
    #[regex(r"[0-9]+(_[0-9]+)*", |lex| lex.slice())]
    IntLiteral(&'s str),

    // Malformed numeric literals: trailing underscore/dot, leading dot (.5), incomplete prefix (0x, 0b, 0o), incomplete exponent (1e), or consecutive underscores
    #[regex(r"[0-9][0-9_]*_|\.[0-9][0-9_]*([eE][+-]?[0-9_]*)?|[0-9][0-9_]*\.[0-9_]*_|[0-9][0-9_]*(\.[0-9][0-9_]*)?[eE][+-]?[0-9_]*_|0[xX][0-9a-fA-F_]*_|0[bB][01_]*_|0[oO][0-7_]*_|[0-9][0-9_]*\.|0[xXbBoO]|[0-9][0-9_]*(\.[0-9][0-9_]*)?[eE][+-]?|[0-9][0-9_]*__[0-9_]*", err_invalid_numeric)]
    InvalidNumeric,

    // -------------------------------------------------------------------------
    // String & Bytes Literals (Zero-Copy Slicing)
    // -------------------------------------------------------------------------
    #[regex(r#"(?s:b"([^"\\]|\\.)*")"#, |lex| lex.slice())]
    DoubleQuotedBytes(&'s str),

    #[token("b\"", err_unterminated_double_quote)]
    UnterminatedDoubleQuotedBytes,

    #[regex(r#"(?s:b'([^'\\]|\\.)*')"#, |lex| lex.slice())]
    SingleQuotedBytes(&'s str),

    #[token("b'", err_unterminated_single_quote)]
    UnterminatedSingleQuotedBytes,

    #[regex(r#"(?s:'([^'\\]|\\.)*')"#, |lex| lex.slice())]
    SingleQuotedString(&'s str),

    #[token("'", err_unterminated_single_quote)]
    UnterminatedSingleQuote,

    #[regex(r#"(?s:"([^"\\]|\\.)*")"#, |lex| lex.slice())]
    DoubleQuotedString(&'s str),

    #[token("\"", err_unterminated_double_quote)]
    UnterminatedDoubleQuote,

    #[regex(r#"(?s:```[a-zA-Z]*\r?\n.*?```)"#, |lex| lex.slice())]
    #[regex(r#"(?s:`([^`\\]|\\.)*`)"#, |lex| lex.slice())]
    BacktickString(&'s str),

    #[token("`", err_unterminated_backtick)]
    UnterminatedBacktick,

    // -------------------------------------------------------------------------
    // Multi-Character Operators & Punctuation
    // -------------------------------------------------------------------------
    #[token("::")]
    DoubleColon,

    #[token("?->")]
    NullsafeArrow,

    #[token("->")]
    Arrow,

    #[token("=>")]
    DoubleArrow,

    #[token("...")]
    Ellipsis,

    #[token("..")]
    DotDot,

    #[token("===")]
    Identical,

    #[token("!==")]
    NotIdentical,

    #[token("==")]
    Equal,

    #[token("!=")]
    NotEqual,

    #[token("<>")]
    NotEqualAlt,

    #[token("<=>")]
    Spaceship,

    #[token("<=")]
    LessThanOrEqual,

    #[token(">=")]
    GreaterThanOrEqual,

    #[token("<<=")]
    ShiftLeftAssign,

    #[token(">>=")]
    ShiftRightAssign,

    #[token("<<")]
    ShiftLeft,

    #[token(">>")]
    ShiftRight,

    #[token("&&")]
    AmpersandAmpersand,

    #[token("||")]
    PipePipe,

    #[token("??=")]
    NullCoalesceAssign,

    #[token("??")]
    NullCoalesce,

    #[token("?:")]
    Elvis,

    #[token("**=")]
    StarStarAssign,

    #[token("**")]
    StarStar,

    #[token("+=")]
    PlusAssign,

    #[token("-=")]
    MinusAssign,

    #[token("*=")]
    StarAssign,

    #[token("/=")]
    SlashAssign,

    #[token("%=")]
    PercentAssign,

    #[token(".=")]
    DotAssign,

    #[token("&=")]
    AmpersandAssign,

    #[token("|=")]
    PipeAssign,

    #[token("^=")]
    CaretAssign,

    #[token("++")]
    PlusPlus,

    #[token("--")]
    MinusMinus,

    #[token("#[")]
    AttributeStart,

    // -------------------------------------------------------------------------
    // Single-Character Operators & Delimiters
    // -------------------------------------------------------------------------
    #[token("+")]
    Plus,

    #[token("-")]
    Minus,

    #[token("*")]
    Star,

    #[token("/")]
    Slash,

    #[token("%")]
    Percent,

    #[token("=")]
    Assign,

    #[token("<")]
    LessThan,

    #[token(">")]
    GreaterThan,

    #[token("&")]
    Ampersand,

    #[token("|")]
    Pipe,

    #[token("^")]
    Caret,

    #[token("~")]
    Tilde,

    #[token("!")]
    Bang,

    #[token("?")]
    Question,

    #[token(":")]
    Colon,

    #[token(";")]
    SemiColon,

    #[token(",")]
    Comma,

    #[token(".")]
    Dot,

    #[token("\\")]
    Backslash,

    #[token("@")]
    At,

    #[token("(")]
    OpenParen,

    #[token(")")]
    CloseParen,

    #[token("[")]
    OpenBracket,

    #[token("]")]
    CloseBracket,

    #[token("{")]
    OpenBrace,

    #[token("}")]
    CloseBrace,
}

impl<'s> Token<'s> {
    /// Returns the variable name without the leading `$` symbol.
    #[inline]
    pub fn variable_name(&self) -> Option<&'s str> {
        match self {
            Token::Variable(name) => Some(&name[1..]),
            _ => None,
        }
    }

    /// Returns the literal slice or a static string representation of this token.
    pub fn as_str(&self) -> &'s str {
        match self {
            Token::DocComment(s) => s,
            Token::Variable(s) => s,
            Token::Ident(s) => s,
            Token::IntLiteral(s) => s,
            Token::FloatLiteral(s) => s,
            Token::SingleQuotedBytes(s) => s,
            Token::DoubleQuotedBytes(s) => s,
            Token::SingleQuotedString(s) => s,
            Token::DoubleQuotedString(s) => s,
            Token::BacktickString(s) => s,
            Token::Fn => "fn",
            Token::Function => "function",
            Token::If => "if",
            Token::Else => "else",
            Token::Elseif => "elseif",
            Token::While => "while",
            Token::Do => "do",
            Token::For => "for",
            Token::Foreach => "foreach",
            Token::As => "as",
            Token::In => "in",
            Token::Loop => "loop",
            Token::Break => "break",
            Token::Continue => "continue",
            Token::Switch => "switch",
            Token::Case => "case",
            Token::Default => "default",
            Token::Match => "match",
            Token::Return => "return",
            Token::Echo => "echo",
            Token::Yield => "yield",
            Token::From => "from",
            Token::Goto => "goto",
            Token::Class => "class",
            Token::Interface => "interface",
            Token::Trait => "trait",
            Token::Enum => "enum",
            Token::Extends => "extends",
            Token::Implements => "implements",
            Token::Public => "public",
            Token::Protected => "protected",
            Token::Private => "private",
            Token::Static => "static",
            Token::Abstract => "abstract",
            Token::Final => "final",
            Token::Readonly => "readonly",
            Token::Shared => "shared",
            Token::Const => "const",
            Token::New => "new",
            Token::Clone => "clone",
            Token::Instanceof => "instanceof",
            Token::Insteadof => "insteadof",
            Token::Namespace => "namespace",
            Token::Use => "use",
            Token::Import => "import",
            Token::Declare => "declare",
            Token::Global => "global",
            Token::Try => "try",
            Token::Catch => "catch",
            Token::Finally => "finally",
            Token::Throw => "throw",
            Token::Async => "async",
            Token::Await => "await",
            Token::Defer => "defer",
            Token::And => "and",
            Token::Or => "or",
            Token::Xor => "xor",
            Token::Isset => "isset",
            Token::Empty => "empty",
            Token::Unset => "unset",
            Token::Exit => "exit",
            Token::Die => "die",
            Token::True => "true",
            Token::False => "false",
            Token::Null => "null",
            Token::TypeString => "string",
            Token::TypeBytes => "bytes",
            Token::TypeRune => "rune",
            Token::TypeInt => "int",
            Token::TypeFloat => "float",
            Token::TypeBool => "bool",
            Token::TypeVoid => "void",
            Token::TypeMixed => "mixed",
            Token::TypeCallable => "callable",
            Token::TypeArray => "array",
            Token::TypeObject => "object",
            Token::TypeIterable => "iterable",
            Token::TypeNever => "never",
            Token::TypeList => "list",
            Token::TypeDict => "dict",
            Token::TypeSet => "set",
            Token::TypeHashMap => "hashmap",
            Token::MagicLine => "__LINE__",
            Token::MagicFile => "__FILE__",
            Token::MagicDir => "__DIR__",
            Token::MagicFunction => "__FUNCTION__",
            Token::MagicClass => "__CLASS__",
            Token::MagicMethod => "__METHOD__",
            Token::MagicTrait => "__TRAIT__",
            Token::MagicNamespace => "__NAMESPACE__",
            Token::DoubleColon => "::",
            Token::NullsafeArrow => "?->",
            Token::Arrow => "->",
            Token::DoubleArrow => "=>",
            Token::Ellipsis => "...",
            Token::DotDot => "..",
            Token::Identical => "===",
            Token::NotIdentical => "!==",
            Token::Equal => "==",
            Token::NotEqual => "!=",
            Token::NotEqualAlt => "<>",
            Token::Spaceship => "<=>",
            Token::LessThanOrEqual => "<=",
            Token::GreaterThanOrEqual => ">=",
            Token::ShiftLeftAssign => "<<=",
            Token::ShiftRightAssign => ">>=",
            Token::ShiftLeft => "<<",
            Token::ShiftRight => ">>",
            Token::AmpersandAmpersand => "&&",
            Token::PipePipe => "||",
            Token::NullCoalesceAssign => "??=",
            Token::NullCoalesce => "??",
            Token::Elvis => "?:",
            Token::StarStarAssign => "**=",
            Token::StarStar => "**",
            Token::PlusAssign => "+=",
            Token::MinusAssign => "-=",
            Token::StarAssign => "*=",
            Token::SlashAssign => "/=",
            Token::PercentAssign => "%=",
            Token::DotAssign => ".=",
            Token::AmpersandAssign => "&=",
            Token::PipeAssign => "|=",
            Token::CaretAssign => "^=",
            Token::PlusPlus => "++",
            Token::MinusMinus => "--",
            Token::AttributeStart => "#[",
            Token::Plus => "+",
            Token::Minus => "-",
            Token::Star => "*",
            Token::Slash => "/",
            Token::Percent => "%",
            Token::Assign => "=",
            Token::LessThan => "<",
            Token::GreaterThan => ">",
            Token::Ampersand => "&",
            Token::Pipe => "|",
            Token::Caret => "^",
            Token::Tilde => "~",
            Token::Bang => "!",
            Token::Question => "?",
            Token::Colon => ":",
            Token::SemiColon => ";",
            Token::Comma => ",",
            Token::Dot => ".",
            Token::Backslash => "\\",
            Token::At => "@",
            Token::OpenParen => "(",
            Token::CloseParen => ")",
            Token::OpenBracket => "[",
            Token::CloseBracket => "]",
            Token::OpenBrace => "{",
            Token::CloseBrace => "}",
            Token::PhpOpen => "<?php",
            Token::PhpEchoOpen => "<?=",
            Token::PhpShortOpen => "<?",
            Token::PhpClose => "?>",
            Token::BlockComment => "/* ... */",
            Token::UnterminatedSingleQuotedBytes => "b'",
            Token::UnterminatedDoubleQuotedBytes => "b\"",
            Token::UnterminatedSingleQuote => "'",
            Token::UnterminatedDoubleQuote => "\"",
            Token::UnterminatedBacktick => "`",
            Token::InvalidVariable => "$",
            Token::InvalidNumeric => "",
        }
    }

    /// Check if this token represents a keyword.
    pub fn is_keyword(&self) -> bool {
        matches!(
            self,
            Token::Fn
                | Token::Function
                | Token::If
                | Token::Else
                | Token::Elseif
                | Token::While
                | Token::Do
                | Token::For
                | Token::Foreach
                | Token::As
                | Token::In
                | Token::Loop
                | Token::Break
                | Token::Continue
                | Token::Switch
                | Token::Case
                | Token::Default
                | Token::Match
                | Token::Return
                | Token::Echo
                | Token::Yield
                | Token::From
                | Token::Goto
                | Token::Class
                | Token::Interface
                | Token::Trait
                | Token::Enum
                | Token::Extends
                | Token::Implements
                | Token::Public
                | Token::Protected
                | Token::Private
                | Token::Static
                | Token::Abstract
                | Token::Final
                | Token::Readonly
                | Token::Shared
                | Token::Const
                | Token::New
                | Token::Clone
                | Token::Instanceof
                | Token::Insteadof
                | Token::Namespace
                | Token::Use
                | Token::Import
                | Token::Declare
                | Token::Global
                | Token::Try
                | Token::Catch
                | Token::Finally
                | Token::Throw
                | Token::Async
                | Token::Await
                | Token::Defer
                | Token::And
                | Token::Or
                | Token::Xor
                | Token::Isset
                | Token::Empty
                | Token::Unset
                | Token::Exit
                | Token::Die
        )
    }

    /// Check if this token represents a type keyword.
    pub fn is_type(&self) -> bool {
        matches!(
            self,
            Token::TypeString
                | Token::TypeBytes
                | Token::TypeRune
                | Token::TypeInt
                | Token::TypeFloat
                | Token::TypeBool
                | Token::TypeVoid
                | Token::TypeMixed
                | Token::TypeCallable
                | Token::TypeArray
                | Token::TypeObject
                | Token::TypeIterable
                | Token::TypeNever
                | Token::TypeList
                | Token::TypeDict
                | Token::TypeSet
                | Token::TypeHashMap
        )
    }

    /// Check if this token represents a PHP magic constant.
    pub fn is_magic_constant(&self) -> bool {
        matches!(
            self,
            Token::MagicLine
                | Token::MagicFile
                | Token::MagicDir
                | Token::MagicFunction
                | Token::MagicClass
                | Token::MagicMethod
                | Token::MagicTrait
                | Token::MagicNamespace
        )
    }

    /// Check if this token is a literal.
    pub fn is_literal(&self) -> bool {
        matches!(
            self,
            Token::IntLiteral(_)
                | Token::FloatLiteral(_)
                | Token::SingleQuotedBytes(_)
                | Token::DoubleQuotedBytes(_)
                | Token::SingleQuotedString(_)
                | Token::DoubleQuotedString(_)
                | Token::BacktickString(_)
                | Token::True
                | Token::False
                | Token::Null
        )
    }

    /// Parse an integer literal to i64 (supporting hex, octal, binary, and decimal).
    pub fn parse_int(&self) -> Option<i64> {
        match self {
            Token::IntLiteral(raw) => {
                let cleaned: String = raw.chars().filter(|c| *c != '_').collect();
                if cleaned.starts_with("0x") || cleaned.starts_with("0X") {
                    i64::from_str_radix(&cleaned[2..], 16).ok()
                } else if cleaned.starts_with("0b") || cleaned.starts_with("0B") {
                    i64::from_str_radix(&cleaned[2..], 2).ok()
                } else if cleaned.starts_with("0o") || cleaned.starts_with("0O") {
                    i64::from_str_radix(&cleaned[2..], 8).ok()
                } else {
                    cleaned.parse::<i64>().ok()
                }
            }
            _ => None,
        }
    }

    /// Parse a float literal to f64.
    pub fn parse_float(&self) -> Option<f64> {
        match self {
            Token::FloatLiteral(raw) => {
                let cleaned: String = raw.chars().filter(|c| *c != '_').collect();
                cleaned.parse::<f64>().ok()
            }
            _ => None,
        }
    }

    /// Extracts the raw inner slice of a string or bytes literal, removing surrounding quotes.
    pub fn raw_string_content(&self) -> Option<&'s str> {
        match self {
            Token::SingleQuotedString(s) | Token::DoubleQuotedString(s) => {
                if s.len() >= 2 {
                    Some(&s[1..s.len() - 1])
                } else {
                    Some("")
                }
            }
            Token::BacktickString(s) => {
                if s.starts_with("```") && s.ends_with("```") && s.len() >= 6 {
                    let mut inner = &s[3..s.len() - 3];
                    if let Some(nl_pos) = inner.find('\n') {
                        let tag = inner[..nl_pos].trim_end_matches('\r');
                        if tag.chars().all(|c| c.is_ascii_alphabetic()) {
                            inner = &inner[nl_pos + 1..];
                        }
                    }
                    if let Some(last_nl) = inner.rfind('\n') {
                        let trailing_after_nl = &inner[last_nl + 1..];
                        if trailing_after_nl.chars().all(|c| c == ' ' || c == '\t') {
                            let mut end = last_nl;
                            if end > 0 && inner.as_bytes()[end - 1] == b'\r' {
                                end -= 1;
                            }
                            inner = &inner[..end];
                        }
                    } else if inner.ends_with("\r\n") {
                        inner = &inner[..inner.len() - 2];
                    } else if inner.ends_with('\n') {
                        inner = &inner[..inner.len() - 1];
                    }
                    Some(inner)
                } else if s.len() >= 2 {
                    Some(&s[1..s.len() - 1])
                } else {
                    Some("")
                }
            }
            Token::SingleQuotedBytes(s) | Token::DoubleQuotedBytes(s) => {
                if s.len() >= 3 {
                    Some(&s[2..s.len() - 1])
                } else {
                    Some("")
                }
            }
            _ => None,
        }
    }

    /// Checks if a double-quoted or markdown heredoc string contains potential interpolation (`$` or `{$`).
    pub fn has_interpolation(&self) -> bool {
        match self {
            Token::DoubleQuotedString(s) => s.contains('$'),
            Token::BacktickString(s) => has_curly_interpolation_str(s),
            _ => false,
        }
    }

    /// Unescapes a UTF-8 string literal (`"..."` or `'...'`).
    ///
    /// An invalid UTF-8 escape such as `\xFF` causes a compile error.
    /// Unicode escapes `\u{...}` are supported.
    pub fn unescape_utf8_string(&self) -> Result<String, String> {
        let content = self.raw_string_content().ok_or_else(|| "Not a string literal".to_string())?;
        let mut result = String::with_capacity(content.len());
        let mut chars = content.chars().peekable();

        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => result.push('\n'),
                    Some('r') => result.push('\r'),
                    Some('t') => result.push('\t'),
                    Some('\\') => result.push('\\'),
                    Some('\'') => result.push('\''),
                    Some('"') => result.push('"'),
                    Some('`') => result.push('`'),
                    Some('$') => result.push('$'),
                    Some('{') => result.push('{'),
                    Some('}') => result.push('}'),
                    Some('0') => result.push('\0'),
                    Some('u') => {
                        // Unicode escape: \u{HEX}
                        if chars.peek() == Some(&'{') {
                            chars.next(); // consume '{'
                            let mut hex = String::new();
                            let mut closed = false;
                            while let Some(&hc) = chars.peek() {
                                if hc == '}' {
                                    chars.next();
                                    closed = true;
                                    break;
                                }
                                if hc.is_ascii_hexdigit() {
                                    hex.push(hc);
                                    chars.next();
                                } else {
                                    break;
                                }
                            }
                            if !closed || hex.is_empty() {
                                return Err("Invalid Unicode escape sequence: expected \\u{...}".to_string());
                            }
                            let codepoint = u32::from_str_radix(&hex, 16)
                                .map_err(|_| format!("Invalid Unicode escape '\\u{{{}}}'", hex))?;
                            let ch = char::from_u32(codepoint)
                                .ok_or_else(|| format!("Invalid Unicode scalar value U+{:X}", codepoint))?;
                            result.push(ch);
                        } else {
                            result.push('\\');
                            result.push('u');
                        }
                    }
                    Some('x') | Some('X') => {
                        let mut hex_str = String::new();
                        if let Some(&c1) = chars.peek() {
                            if c1.is_ascii_hexdigit() {
                                hex_str.push(c1);
                                chars.next();
                                if let Some(&c2) = chars.peek() {
                                    if c2.is_ascii_hexdigit() {
                                        hex_str.push(c2);
                                        chars.next();
                                    }
                                }
                            }
                        }
                        if let Ok(byte) = u8::from_str_radix(&hex_str, 16) {
                            result.push(byte as char);
                        } else {
                            result.push('\\');
                            result.push('x');
                        }
                    }
                    Some(other) => {
                        result.push('\\');
                        result.push(other);
                    }
                    None => result.push('\\'),
                }
            } else {
                result.push(c);
            }
        }

        Ok(result)
    }

    /// Unescapes a Bytes literal (`b"..."` or `b'...'`).
    ///
    /// Accepts arbitrary bytes via `\xNN`. Unicode escapes `\u{...}` are rejected.
    pub fn unescape_bytes(&self) -> Result<Vec<u8>, String> {
        let content = self.raw_string_content().ok_or_else(|| "Not a bytes literal".to_string())?;
        let mut result = Vec::with_capacity(content.len());
        let mut chars = content.chars().peekable();

        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => result.push(b'\n'),
                    Some('r') => result.push(b'\r'),
                    Some('t') => result.push(b'\t'),
                    Some('\\') => result.push(b'\\'),
                    Some('\'') => result.push(b'\''),
                    Some('"') => result.push(b'"'),
                    Some('`') => result.push(b'`'),
                    Some('$') => result.push(b'$'),
                    Some('0') => result.push(0),
                    Some('u') => {
                        return Err("Unicode escapes (\\u{...}) are not allowed in bytes literals (b\"...\").".to_string());
                    }
                    Some('x') | Some('X') => {
                        let mut hex_str = String::new();
                        if let Some(&c1) = chars.peek() {
                            if c1.is_ascii_hexdigit() {
                                hex_str.push(c1);
                                chars.next();
                                if let Some(&c2) = chars.peek() {
                                    if c2.is_ascii_hexdigit() {
                                        hex_str.push(c2);
                                        chars.next();
                                    }
                                }
                            }
                        }
                        if let Ok(byte) = u8::from_str_radix(&hex_str, 16) {
                            result.push(byte);
                        } else {
                            result.push(b'\\');
                            result.push(b'x');
                        }
                    }
                    Some(other) => {
                        result.push(b'\\');
                        let mut buf = [0u8; 4];
                        result.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
                    }
                    None => result.push(b'\\'),
                }
            } else {
                let mut buf = [0u8; 4];
                result.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }

        Ok(result)
    }

    /// Unescapes common escape characters within a string literal.
    pub fn unescape_string(&self) -> Option<String> {
        self.unescape_utf8_string().ok()
    }
}

impl<'s> fmt::Display for Token<'s> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Finds the first `\xNN` escape sequence where the byte value exceeds 0x7F (non-ASCII byte).
pub fn find_invalid_utf8_escape(raw: &str) -> Option<String> {
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('x') | Some('X') => {
                    let mut hex = String::new();
                    if let Some(&c1) = chars.peek() {
                        if c1.is_ascii_hexdigit() {
                            hex.push(c1);
                            chars.next();
                            if let Some(&c2) = chars.peek() {
                                if c2.is_ascii_hexdigit() {
                                    hex.push(c2);
                                    chars.next();
                                }
                            }
                        }
                    }
                    if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                        if byte > 0x7F {
                            return Some(hex);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Unescapes raw string literal slice into raw bytes (`Vec<u8>`).
pub fn unescape_string_to_bytes(raw: &str) -> Vec<u8> {
    let content = if (raw.starts_with('"') && raw.ends_with('"'))
        || (raw.starts_with('\'') && raw.ends_with('\''))
        || (raw.starts_with('`') && raw.ends_with('`'))
    {
        if raw.len() >= 2 {
            &raw[1..raw.len() - 1]
        } else {
            ""
        }
    } else if raw.starts_with("b\"") && raw.ends_with('"') && raw.len() >= 3 {
        &raw[2..raw.len() - 1]
    } else if raw.starts_with("b'") && raw.ends_with('\'') && raw.len() >= 3 {
        &raw[2..raw.len() - 1]
    } else {
        raw
    };

    let mut result = Vec::with_capacity(content.len());
    let mut chars = content.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => result.push(b'\n'),
                Some('r') => result.push(b'\r'),
                Some('t') => result.push(b'\t'),
                Some('\\') => result.push(b'\\'),
                Some('\'') => result.push(b'\''),
                Some('"') => result.push(b'"'),
                Some('`') => result.push(b'`'),
                Some('$') => result.push(b'$'),
                Some('0') => result.push(0),
                Some('u') => {
                    if chars.peek() == Some(&'{') {
                        chars.next();
                        let mut hex = String::new();
                        while let Some(&hc) = chars.peek() {
                            if hc == '}' {
                                chars.next();
                                break;
                            }
                            if hc.is_ascii_hexdigit() {
                                hex.push(hc);
                                chars.next();
                            } else {
                                break;
                            }
                        }
                        if let Ok(cp) = u32::from_str_radix(&hex, 16) {
                            if let Some(ch) = char::from_u32(cp) {
                                let mut buf = [0u8; 4];
                                result.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            }
                        }
                    } else {
                        result.push(b'\\');
                        result.push(b'u');
                    }
                }
                Some('x') | Some('X') => {
                    let mut hex_str = String::new();
                    if let Some(&c1) = chars.peek() {
                        if c1.is_ascii_hexdigit() {
                            hex_str.push(c1);
                            chars.next();
                            if let Some(&c2) = chars.peek() {
                                if c2.is_ascii_hexdigit() {
                                    hex_str.push(c2);
                                    chars.next();
                                }
                            }
                        }
                    }
                    if let Ok(byte) = u8::from_str_radix(&hex_str, 16) {
                        result.push(byte);
                    } else {
                        result.push(b'\\');
                        result.push(b'x');
                    }
                }
                Some(other) => {
                    result.push(b'\\');
                    let mut buf = [0u8; 4];
                    result.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
                }
                None => result.push(b'\\'),
            }
        } else {
            let mut buf = [0u8; 4];
            result.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }

    result
}

/// Helper that checks if a string contains curly braces variable interpolation (e.g. `{$name}` or `{ $name }`).
pub fn has_curly_interpolation_str(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'{' {
            let mut p = i + 1;
            while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }
            if p < bytes.len() && bytes[p] == b'$' {
                let mut j = p;
                let mut depth = 1;
                while j < bytes.len() {
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'{' {
                        depth += 1;
                    } else if bytes[j] == b'}' {
                        depth -= 1;
                        if depth == 0 {
                            return true;
                        }
                    }
                    j += 1;
                }
            }
        }
        i += 1;
    }
    false
}
