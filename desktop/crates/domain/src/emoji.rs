//! Catalogue d'émojis embarqué (aucun réseau), recherche, et codes `:wave:` dans la saisie.
//!
//! Données : `data/emojis.tsv`, tirées par `data/generate-emojis.mjs` du paquet `emojibase-data` du client web, donc mêmes émojis et
//! mêmes codes que lui ; noms et mots-clés en français.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

/// Propositions au plus dans l'autocomplétion.
pub const MAX_EMOJI_SUGGESTIONS: usize = 8;
/// Lettres à taper après « : » avant de proposer : une seule se confondrait avec « :D » ou « :p ».
const MIN_QUERY_CHARS: usize = 2;

/// Catégories du sélecteur (`EmojiPicker.tsx`) : numéro du groupe, titre, émoji de l'onglet.
pub const EMOJI_GROUPS: [(u8, &str, &str); 9] = [
    (0, "Smileys", "😀"),
    (1, "Personnes", "🧑"),
    (3, "Animaux et nature", "🐶"),
    (4, "Nourriture", "🍔"),
    (5, "Voyages", "✈️"),
    (6, "Activités", "⚽"),
    (7, "Objets", "💡"),
    (8, "Symboles", "❤️"),
    (9, "Drapeaux", "🚩"),
];

#[derive(Debug, PartialEq, Eq)]
pub struct Emoji {
    pub text: &'static str,
    pub group: u8,
    /// Codes sans les deux-points ; le premier est le principal.
    pub shortcodes: Vec<&'static str>,
    /// Nom français.
    pub name: &'static str,
    /// Mots du nom puis mots-clés, sans accent.
    words: Vec<String>,
    /// Nombre de mots du nom, en tête de `words`.
    name_words: usize,
}

impl Emoji {
    pub fn shortcode(&self) -> &'static str {
        self.shortcodes.first().copied().unwrap_or_default()
    }

    /// Pertinence pour `query`, déjà passée par [`fold`] : plus petit, meilleur. `None` : ne correspond pas.
    fn rank(&self, query: &[String]) -> Option<u8> {
        let code = query.join("_");
        let codes = |test: &dyn Fn(&str) -> bool| self.shortcodes.iter().any(|shortcode| test(shortcode));
        // Tous les mots tapés comptent : « coeur rouge » n'est pas tout ce qui est rouge.
        let words = |test: &dyn Fn(&str, &str) -> bool| query.iter().all(|typed| self.words.iter().any(|word| test(word, typed)));
        if codes(&|c| c == code) || self.words[..self.name_words] == *query {
            Some(0)
        } else if words(&|word, typed| word == typed) {
            Some(1)
        } else if codes(&|c| c.starts_with(&code)) {
            Some(2)
        } else if words(&|word, typed| word.starts_with(typed)) {
            Some(3)
        } else if codes(&|c| c.contains(&code)) {
            Some(4)
        } else {
            None
        }
    }
}

static CATALOGUE: LazyLock<Vec<Emoji>> = LazyLock::new(|| {
    let entry = |line: &'static str| {
        let mut fields = line.split('\t');
        let group = fields.next()?.parse().ok()?;
        let (text, codes, name, tags) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
        let mut words = fold(name);
        let name_words = words.len();
        words.extend(tags.split_whitespace().map(str::to_owned));
        Some(Emoji { text, group, shortcodes: codes.split(' ').collect(), name, words, name_words })
    };
    include_str!("../data/emojis.tsv").lines().filter(|line| !line.starts_with('#')).filter_map(entry).collect()
});

static BY_SHORTCODE: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    let mut codes = HashMap::new();
    for emoji in CATALOGUE.iter() {
        for code in &emoji.shortcodes {
            // Premier arrivé : même choix que le web quand deux émojis partagent un code.
            codes.entry(*code).or_insert(emoji.text);
        }
    }
    codes
});

/// Tous les émojis, dans l'ordre Unicode.
pub fn emojis() -> &'static [Emoji] {
    &CATALOGUE
}

/// Mots de `text`, en minuscules et sans accent : « Cœur ÉTÉ » → `coeur`, `ete`.
fn fold(text: &str) -> Vec<String> {
    let mut plain = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => plain.push('a'),
            'ç' => plain.push('c'),
            'è' | 'é' | 'ê' | 'ë' => plain.push('e'),
            'ì' | 'í' | 'î' | 'ï' => plain.push('i'),
            'ñ' => plain.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => plain.push('o'),
            'ù' | 'ú' | 'û' | 'ü' => plain.push('u'),
            'ý' | 'ÿ' => plain.push('y'),
            'œ' => plain.push_str("oe"),
            'æ' => plain.push_str("ae"),
            c if c.is_ascii_alphanumeric() => plain.push(c),
            // Accent isolé (texte décomposé) : la lettre qu'il suit est déjà là.
            '\u{300}'..='\u{36f}' => {}
            _ => plain.push(' '),
        }
    }
    plain.split_whitespace().map(str::to_owned).collect()
}

/// Émojis dont un code, le nom ou un mot-clé correspond à `query`, les plus pertinents d'abord. Vide pour une recherche vide.
pub fn search_emojis(query: &str) -> Vec<&'static Emoji> {
    let query = fold(query);
    if query.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u8, &Emoji)> = CATALOGUE.iter().filter_map(|emoji| Some((emoji.rank(&query)?, emoji))).collect();
    // Tri stable : à pertinence égale, l'ordre Unicode.
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, emoji)| emoji).collect()
}

fn is_code_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '+')
}

/// Code en cours de saisie : portion de `text` allant du « : » au curseur, ou `None`. Le « : » doit ouvrir un mot, ce qui écarte
/// `http://`, `@alice:serveur`, `12:30` et la fin d'un `:code:`.
pub fn emoji_query(text: &str, cursor: usize) -> Option<Range<usize>> {
    let before = text.get(..cursor)?;
    let head = before.trim_end_matches(is_code_char);
    let typed = &before[head.len()..];
    let start = head.strip_suffix(':')?;
    let opens_a_word = start.is_empty() || start.ends_with(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '«'));
    let enough = typed.chars().count() >= MIN_QUERY_CHARS && typed.chars().any(char::is_alphabetic);
    (opens_a_word && enough).then_some(start.len()..cursor)
}

/// Remplace les `:code:` connus par leur émoji, à l'envoi. Les adresses web et les codes inconnus restent tels quels.
pub fn replace_shortcodes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_inclusive(char::is_whitespace) {
        if word.contains("://") {
            out.push_str(word);
            continue;
        }
        let mut rest = word;
        while let Some(open) = rest.find(':') {
            let after = &rest[open + 1..];
            let code = after.find(':').map(|close| &after[..close]);
            // Collé à un mot, ce n'est pas un code : `@alice:wave:8448`.
            let glued = rest[..open].ends_with(char::is_alphanumeric);
            match code.filter(|_| !glued).and_then(|code| BY_SHORTCODE.get(code.to_ascii_lowercase().as_str()).map(|emoji| (code, emoji))) {
                Some((code, emoji)) => {
                    out.push_str(&rest[..open]);
                    out.push_str(emoji);
                    rest = &after[code.len() + 1..];
                }
                None => {
                    out.push_str(&rest[..=open]);
                    rest = after;
                }
            }
        }
        out.push_str(rest);
    }
    out
}

/// Même émoji, au sélecteur de variation près ? « 👍 » et « 👍\u{fe0f} » s'affichent pareil, mais Matrix y voit deux réactions.
pub fn same_emoji(a: &str, b: &str) -> bool {
    let plain = |text: &str| text.replace('\u{fe0f}', "");
    plain(a) == plain(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QUICK_EMOJIS;

    fn found(query: &str) -> Vec<&'static str> {
        search_emojis(query).iter().map(|emoji| emoji.text).collect()
    }

    #[test]
    fn the_catalogue_is_complete_and_consistent() {
        assert_eq!(emojis().len(), 1914, "voir data/generate-emojis.mjs");
        for emoji in emojis() {
            assert!(!emoji.text.is_empty() && !emoji.name.is_empty() && !emoji.shortcode().is_empty(), "{emoji:?}");
            assert!(EMOJI_GROUPS.iter().any(|(group, ..)| *group == emoji.group), "{emoji:?}");
        }
        for (group, title, icon) in EMOJI_GROUPS {
            assert!(emojis().iter().filter(|emoji| emoji.group == group).count() > 50, "{title}");
            assert!(emojis().iter().any(|emoji| emoji.text == icon), "{title}");
        }
        for quick in QUICK_EMOJIS {
            assert!(emojis().iter().any(|emoji| emoji.text == quick), "{quick} : même clé que dans la grille");
        }
    }

    #[test]
    fn search_understands_codes_and_french_words() {
        assert_eq!(found("wave")[0], "👋");
        assert_eq!(found(":wave:")[0], "👋");
        assert_eq!((found("thumbsup")[0], found("thumbsdown")[0]), ("👍", "👎"));
        assert!(found("bonjour").contains(&"👋"));
        assert!(found("Cœur").contains(&"❤️") && found("coeur") == found("Cœur"));
        assert_eq!(found("fusée")[0], "🚀", "le nom exact avant ceux qui n'ont que le mot-clé");
        assert!(found("fete").contains(&"🎉"), "sans accent");
        assert_eq!(found("cœur rouge")[0], "❤️", "tous les mots comptent");
        assert!(found("france").contains(&"🇫🇷"));
        assert!(found("zzzz").is_empty() && found(" : ").is_empty());
    }

    #[test]
    fn a_code_is_completed_only_when_it_opens_a_word() {
        let query = |text: &str| emoji_query(text, text.len()).map(|range| text[range].to_owned());
        assert_eq!(query(":wa").as_deref(), Some(":wa"));
        assert_eq!(query("salut :cœ").as_deref(), Some(":cœ"));
        assert_eq!(query("(:wave").as_deref(), Some(":wave"));
        for other in [":", ":w", ":D", "http://", "http://ex", "@alice:serveur", "à 12:30", ":30", ":wave:", ":wave:ab", "a::bc", "ça :wa va"] {
            assert_eq!(query(other), None, "{other}");
        }
        assert_eq!(emoji_query(":wave", 3), Some(0..3), "jusqu'au curseur");
        assert_eq!(emoji_query("é", 1), None, "curseur au milieu d'un caractère");
    }

    #[test]
    fn known_codes_are_replaced_and_everything_else_is_kept() {
        assert_eq!(replace_shortcodes("salut :wave: !"), "salut 👋 !");
        assert_eq!(replace_shortcodes(":+1: :-1:"), "👍 👎");
        assert_eq!(replace_shortcodes(":wave::tada:\n:WAVE:"), "👋🎉\n👋");
        for kept in [
            "http://x.org:wave:80", "@alice:wave:8448", "12:30:45", ":inconnu:", ":wave", "a : b : c", "::", "", "  deux  espaces ",
        ] {
            assert_eq!(replace_shortcodes(kept), kept);
        }
        assert_eq!(replace_shortcodes(":inconnu:wave:"), ":inconnu:wave:", "le second « : » est collé à un mot");
    }

    #[test]
    fn variation_selectors_do_not_make_two_emojis() {
        assert!(same_emoji("👍", "👍\u{fe0f}") && same_emoji("❤️", "❤"));
        assert!(!same_emoji("👍", "👎"));
    }
}
