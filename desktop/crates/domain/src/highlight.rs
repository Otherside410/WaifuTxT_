//! Coloration syntaxique des blocs de code : un découpage lexical par langage (mots-clés, chaînes, commentaires, nombres),
//! sans analyse grammaticale. Un langage absent ou inconnu n'est pas coloré.

use std::ops::Range;

/// Nature d'une portion de code colorée ; ce qui n'est pas renvoyé garde la couleur du texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Keyword,
    String,
    Comment,
    Number,
    /// Type, balise ou clé, selon le langage.
    Name,
    /// Ligne ajoutée ou retirée d'un `diff`.
    Added,
    Removed,
}

/// Règles lexicales d'une famille de langages.
struct Language {
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    /// Délimiteurs de chaîne ; une chaîne s'arrête à la fin de la ligne, sauf si son délimiteur est dans `multiline`.
    quotes: &'static [&'static str],
    multiline: &'static [&'static str],
    keywords: &'static str,
    ignore_case: bool,
    /// Les mots qui commencent par une majuscule sont des types.
    types: bool,
    /// Les mots suivis de `:` (ou de `=` en TOML) sont des clés.
    keys: Option<char>,
}

const PLAIN: Language = Language {
    line_comments: &[],
    block_comment: None,
    quotes: &["\"", "'"],
    multiline: &[],
    keywords: "",
    ignore_case: false,
    types: false,
    keys: None,
};
const C_LIKE: Language = Language { line_comments: &["//"], block_comment: Some(("/*", "*/")), types: true, ..PLAIN };

const RUST: Language = Language {
    multiline: &["\""],
    keywords: "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while",
    ..C_LIKE
};
const JAVASCRIPT: Language = Language {
    quotes: &["\"", "'", "`"],
    multiline: &["`"],
    keywords: "abstract any as async await boolean break case catch class const continue declare default delete do else enum export extends false finally for from function get if implements import in instanceof interface keyof let namespace never new null number of private protected public readonly return set static string super switch this throw true try type typeof undefined unknown var void while yield",
    ..C_LIKE
};
const PYTHON: Language = Language {
    line_comments: &["#"],
    quotes: &["\"\"\"", "'''", "\"", "'"],
    multiline: &["\"\"\"", "'''"],
    keywords: "and as assert async await break case class continue def del elif else except False finally for from global if import in is lambda match None nonlocal not or pass raise return self True try while with yield",
    types: true,
    ..PLAIN
};
const SHELL: Language = Language {
    line_comments: &["#"],
    multiline: &["\"", "'"],
    keywords: "case cd do done echo elif else esac exit export fi for function if in local return set shift source sudo then unset until while",
    ..PLAIN
};
const C_FAMILY: Language = Language {
    keywords: "abstract as async auto await base bool boolean break byte case catch chan char class const constexpr continue data default defer delete do double else enum explicit extends extern false final finally float for foreach friend fun func go goto if implements import in inline instanceof int interface internal is let long map namespace new nil noexcept null nullptr object operator out override package private protected public range readonly record return sealed select short signed sizeof static string struct super switch template this throw throws true try type typedef typename uint union unsigned using val var virtual void volatile when while",
    ..C_LIKE
};
const RUBY_PHP: Language = Language {
    line_comments: &["#", "//"],
    keywords: "abstract and array as begin break case catch class const continue def default do echo else elsif elseif end ensure extends false final finally fn for foreach function if implements include interface module namespace new next nil not null or private protected public redo require rescue return self static switch then this throw trait true try undef unless until use var when while yield",
    types: true,
    ..PLAIN
};
const JSON: Language = Language { line_comments: &["//"], keywords: "true false null", quotes: &["\""], keys: Some(':'), ..PLAIN };
const YAML: Language = Language { line_comments: &["#"], keywords: "true false null yes no on off", keys: Some(':'), ..PLAIN };
const TOML: Language = Language {
    line_comments: &["#"],
    quotes: &["\"\"\"", "'''", "\"", "'"],
    multiline: &["\"\"\"", "'''"],
    keywords: "true false",
    keys: Some('='),
    ..PLAIN
};
const CSS: Language = Language { block_comment: Some(("/*", "*/")), keys: Some(':'), ..PLAIN };
const SQL: Language = Language {
    line_comments: &["--"],
    block_comment: Some(("/*", "*/")),
    keywords: "add all alter and as asc begin between by case check column commit constraint create cross default delete desc distinct drop else end exists false foreign from full group having if in index inner insert into is join key left like limit not null on or order outer primary references returning right rollback select set table then transaction true union unique update using values view when where with",
    ignore_case: true,
    ..PLAIN
};

fn language(name: &str) -> Option<&'static Language> {
    Some(match name {
        "rust" | "rs" => &RUST,
        "javascript" | "js" | "jsx" | "mjs" | "typescript" | "ts" | "tsx" => &JAVASCRIPT,
        "python" | "py" | "python3" => &PYTHON,
        "bash" | "sh" | "shell" | "zsh" | "console" | "dockerfile" | "makefile" | "make" => &SHELL,
        "c" | "h" | "cpp" | "c++" | "hpp" | "cc" | "java" | "kotlin" | "kt" | "csharp" | "cs" | "c#" | "go" | "golang" | "swift"
        | "scala" | "dart" => &C_FAMILY,
        "ruby" | "rb" | "php" => &RUBY_PHP,
        "json" | "jsonc" | "json5" => &JSON,
        "yaml" | "yml" => &YAML,
        "toml" | "ini" => &TOML,
        "css" | "scss" | "less" => &CSS,
        "sql" | "postgresql" | "mysql" | "sqlite" => &SQL,
        _ => return None,
    })
}

/// Portions colorées de `code` (triées, disjointes, sur des frontières de caractère) pour le langage annoncé `name`.
pub fn highlight(name: Option<&str>, code: &str) -> Vec<(Range<usize>, Token)> {
    // « rust,ignore » ou « js {1,3} » : seul le premier mot désigne le langage.
    let name = name.unwrap_or_default().split(|c: char| c == ',' || c == '{' || c.is_whitespace()).next().unwrap_or_default().to_lowercase();
    match name.as_str() {
        "diff" | "patch" => diff(code),
        "html" | "xml" | "svg" | "vue" | "svelte" => markup(code),
        _ => language(&name).map(|language| lex(language, code)).unwrap_or_default(),
    }
}

/// Fin de la portion qui commence à `from` et va jusqu'à `end` inclus (ou la fin du code).
fn through(code: &str, from: usize, end: &str) -> usize {
    code[from..].find(end).map_or(code.len(), |i| from + i + end.len())
}

fn line_end(code: &str, from: usize) -> usize {
    code[from..].find('\n').map_or(code.len(), |i| from + i)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Fin de la chaîne ouverte par `quote` à la position `at` (délimiteur compris) ; `\` protège le caractère suivant.
fn string_end(code: &str, at: usize, quote: &str, multiline: bool) -> usize {
    let mut chars = code[at + quote.len()..].char_indices().map(|(i, c)| (at + quote.len() + i, c));
    while let Some((i, c)) = chars.next() {
        if code[i..].starts_with(quote) {
            return i + quote.len();
        }
        match c {
            '\\' => {
                chars.next();
            }
            '\n' if !multiline => return i,
            _ => {}
        }
    }
    code.len()
}

fn lex(language: &Language, code: &str) -> Vec<(Range<usize>, Token)> {
    let is_keyword = |word: &str| {
        language.keywords.split(' ').any(|k| k == word || (language.ignore_case && k.eq_ignore_ascii_case(word)))
    };
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(c) = code[at..].chars().next() {
        let rest = &code[at..];
        let after_word = code[..at].ends_with(is_word);
        // « # » ne commente qu'en début de mot : `$#`, `a#b` et les URL n'en sont pas.
        let comment = language.line_comments.iter().any(|mark| {
            rest.starts_with(mark) && (*mark != "#" || code[..at].chars().next_back().is_none_or(char::is_whitespace))
        });
        let mut end = at + c.len_utf8();
        let token = if comment {
            end = line_end(code, at);
            Some(Token::Comment)
        } else if let Some((_, close)) = language.block_comment.filter(|(open, _)| rest.starts_with(open)) {
            end = through(code, at + 2, close);
            Some(Token::Comment)
        } else if let Some(quote) = language.quotes.iter().find(|quote| rest.starts_with(**quote)) {
            let closed = string_end(code, at, quote, language.multiline.contains(quote));
            // Durée de vie Rust (`&'a str`) : une apostrophe qui n'encadre pas un seul caractère n'ouvre pas de chaîne.
            let literal = code[at + quote.len()..closed].trim_end_matches(quote);
            if std::ptr::eq(language, &RUST) && *quote == "'" && literal.chars().count() != 1 && !literal.starts_with('\\') {
                None
            } else {
                end = closed;
                let key = language.keys.is_some_and(|sign| code[end..].trim_start_matches(' ').starts_with(sign));
                Some(if key { Token::Name } else { Token::String })
            }
        } else if c.is_ascii_digit() && !after_word {
            let number = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
            end = at + rest.find(|c| !number(c)).unwrap_or(rest.len());
            // « 0..10 » : l'intervalle n'est pas un nombre.
            end = at + code[at..end].find("..").unwrap_or(end - at);
            Some(Token::Number)
        } else if is_word(c) {
            end = at + rest.find(|c: char| !is_word(c) && !(language.keys.is_some() && c == '-')).unwrap_or(rest.len());
            let word = &code[at..end];
            let key = language.keys.is_some_and(|sign| code[end..].trim_start_matches(' ').starts_with(sign));
            if key {
                Some(Token::Name)
            } else if is_keyword(word) {
                Some(Token::Keyword)
            } else {
                (language.types && c.is_uppercase()).then_some(Token::Name)
            }
        } else {
            None
        };
        found.extend(token.map(|token| (at..end, token)));
        at = end;
    }
    found
}

fn diff(code: &str) -> Vec<(Range<usize>, Token)> {
    let mut start = 0;
    code.split_inclusive('\n')
        .filter_map(|line| {
            let range = start..start + line.trim_end_matches('\n').len();
            start += line.len();
            let token = match line.as_bytes().first()? {
                _ if line.starts_with("+++") || line.starts_with("---") => Token::Comment,
                b'+' => Token::Added,
                b'-' => Token::Removed,
                b'@' => Token::Keyword,
                _ => return None,
            };
            Some((range, token))
        })
        .collect()
}

/// HTML et XML : commentaires, noms de balise et valeurs d'attribut.
fn markup(code: &str) -> Vec<(Range<usize>, Token)> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(open) = code[at..].find('<').map(|i| at + i) {
        if code[open..].starts_with("<!--") {
            at = through(code, open, "-->");
            found.push((open..at, Token::Comment));
            continue;
        }
        let name = open + 1 + usize::from(code[open + 1..].starts_with(['/', '!', '?']));
        at = name + code[name..].find(|c: char| !is_word(c) && c != '-' && c != ':').unwrap_or(code.len() - name);
        if at > name {
            found.push((name..at, Token::Keyword));
            while let Some(i) = code[at..].find(['"', '\'', '>']).map(|i| at + i) {
                if code[i..].starts_with('>') {
                    break;
                }
                at = through(code, i + 1, &code[i..=i]);
                found.push((i..at, Token::String));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens<'a>(name: &str, code: &'a str) -> Vec<(&'a str, Token)> {
        highlight(Some(name), code).into_iter().map(|(range, token)| (&code[range], token)).collect()
    }

    #[test]
    fn rust_keywords_strings_comments_numbers_and_lifetimes() {
        assert_eq!(
            tokens("rust", "fn f<'a>(x: &'a str) -> Vec { let c = '\\n'; \"é\\\"\" ; 0x1F 0..9 } // fin"),
            [
                ("fn", Token::Keyword),
                ("Vec", Token::Name),
                ("let", Token::Keyword),
                ("'\\n'", Token::String),
                ("\"é\\\"\"", Token::String),
                ("0x1F", Token::Number),
                ("0", Token::Number),
                ("9", Token::Number),
                ("// fin", Token::Comment),
            ]
        );
    }

    #[test]
    fn each_family_uses_its_own_rules() {
        assert_eq!(
            tokens("py", "# a\nx = '''b\nc''' # d"),
            [("# a", Token::Comment), ("'''b\nc'''", Token::String), ("# d", Token::Comment)]
        );
        assert_eq!(
            tokens("json", r#"{"a": "b", "n": null}"#),
            [("\"a\"", Token::Name), ("\"b\"", Token::String), ("\"n\"", Token::Name), ("null", Token::Keyword)]
        );
        assert_eq!(tokens("SQL", "select a -- b"), [("select", Token::Keyword), ("-- b", Token::Comment)]);
        assert_eq!(tokens("sh", "echo $# a#b"), [("echo", Token::Keyword)]);
        assert_eq!(tokens("diff", "@@ x\n-a\n+b\n c"), [("@@ x", Token::Keyword), ("-a", Token::Removed), ("+b", Token::Added)]);
        assert_eq!(
            tokens("html", "<a href=\"x\">t</a><!-- c -->"),
            [("a", Token::Keyword), ("\"x\"", Token::String), ("a", Token::Keyword), ("<!-- c -->", Token::Comment)]
        );
        assert_eq!(tokens("yaml", "ma-cle: true"), [("ma-cle", Token::Name), ("true", Token::Keyword)]);
    }

    #[test]
    fn an_unknown_or_missing_language_is_not_colored() {
        assert!(highlight(None, "fn a() {}").is_empty());
        assert!(tokens("klingon", "fn a() {}").is_empty());
        assert_eq!(tokens("rust,ignore", "fn"), [("fn", Token::Keyword)]);
    }

    #[test]
    fn ranges_are_ordered_disjoint_and_on_character_boundaries_even_on_broken_code() {
        let broken = [
            "\"é", "'", "/* é", "/*/", "é'é", "`${", "'''", "\\", "<é", "<!--", "<a b='é", "1..é", "\"\\", "--é", "+é\n-", "#é", "</", "«\u{a0}»",
        ];
        for language in ["rust", "js", "py", "sh", "c", "php", "json", "yaml", "toml", "css", "sql", "diff", "html"] {
            for code in broken.iter().map(|code| (*code).to_owned()).chain([broken.concat(), broken.join("\n")]) {
                let mut last = 0;
                for (range, _) in highlight(Some(language), &code) {
                    assert!(range.start >= last && range.start < range.end, "{language} {code:?} {range:?}");
                    assert!(code.get(range.clone()).is_some(), "{language} {code:?} {range:?}");
                    last = range.end;
                }
            }
        }
    }
}
