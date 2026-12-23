//! Texte d'un message : liens http(s), mentions `@` et majuscule automatique à la saisie.
//!
//! Fonctions pures. Toutes les positions sont des décalages en octets UTF-8, sur des frontières de caractère.

use std::ops::Range;

/// Nombre maximal de membres proposés par l'autocomplétion `@`.
pub const MAX_MENTION_SUGGESTIONS: usize = 8;
/// Longueur maximale (en caractères) de l'aperçu d'un message cité.
const QUOTE_MAX_CHARS: usize = 120;
const TRAILING_PUNCTUATION: &str = ".,;:!?'\"*_»”’…";

/// Partie locale d'un identifiant Matrix : `alice` pour `@alice:serveur`.
pub fn localpart(user_id: &str) -> &str {
    user_id.trim_start_matches('@').split(':').next().unwrap_or(user_id)
}

/// Membre d'un salon : de quoi l'autocompléter et reconnaître ses mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberVm {
    /// Identifiant Matrix complet (`@alice:serveur`).
    pub user_id: String,
    /// Nom d'affichage dans le salon, ou partie locale à défaut.
    pub name: String,
}

/// URL prête à être ouverte dans le navigateur (schéma en minuscules), ou `None` si `candidate` n'est pas une URL
/// **http(s)** avec un hôte. Aucun autre schéma n'est jamais accepté.
pub fn web_url(candidate: &str) -> Option<String> {
    let (scheme, rest) = candidate.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    if rest.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '\\')) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    host.starts_with(|c: char| c.is_alphanumeric() || c == '[').then(|| format!("{scheme}://{rest}"))
}

/// Liens http(s) de `text`, dans l'ordre : position dans le texte et URL validée par [`web_url`]. La ponctuation qui suit
/// l'adresse (`.`, `,`, parenthèse fermante non ouverte dans l'URL…) n'en fait pas partie.
pub fn find_links(text: &str) -> Vec<(Range<usize>, String)> {
    // Même longueur que `text` : seuls les octets ASCII changent.
    let lower = text.to_ascii_lowercase();
    let mut links = Vec::new();
    let mut from = 0;
    while let Some(start) = lower[from..].find("http").map(|i| from + i) {
        from = start + "http".len();
        if !(lower[start..].starts_with("http://") || lower[start..].starts_with("https://"))
            || text[..start].ends_with(char::is_alphanumeric)
        {
            continue;
        }
        let stop = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"');
        let end = text[start..].find(stop).map_or(text.len(), |i| start + i);
        let shown = trim_url(&text[start..end]);
        if let Some(url) = web_url(shown) {
            from = start + shown.len();
            links.push((start..from, url));
        }
    }
    links
}

/// Retire la ponctuation finale d'une URL ; une fermante n'est retirée que si elle n'est pas ouverte dans l'URL.
fn trim_url(mut url: &str) -> &str {
    while let Some(last) = url.chars().next_back() {
        let unbalanced = |open: char| url.matches(last).count() > url.matches(open).count();
        let cut = match last {
            ')' => unbalanced('('),
            ']' => unbalanced('['),
            '}' => unbalanced('{'),
            c => TRAILING_PUNCTUATION.contains(c),
        };
        if !cut {
            break;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
    url
}

/// Mention reconnue dans un texte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub range: Range<usize>,
    pub user_id: String,
    /// Nom du membre ; `None` si l'identifiant complet n'est pas celui d'un membre connu.
    pub name: Option<String>,
}

fn is_localpart_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '=' | '-' | '/' | '+')
}

/// Mentions de `text`, hors liens : `@alice:serveur` (identifiant complet) ou `@alice` (partie locale d'un membre, sans
/// tenir compte de la casse). Une partie locale portée par **plusieurs** membres est laissée telle quelle : on ne notifie
/// pas quelqu'un au hasard. Une adresse électronique n'est pas une mention.
pub fn find_mentions(text: &str, members: &[MemberVm]) -> Vec<Mention> {
    let links = find_links(text);
    let mut found: Vec<Mention> = Vec::new();
    for (at, _) in text.match_indices('@') {
        let inside_link = links.iter().any(|(range, _)| range.contains(&at));
        if inside_link || text[..at].ends_with(|c: char| c.is_alphanumeric() || is_localpart_char(c)) {
            continue;
        }
        found.extend(full_id_at(text, at, members).or_else(|| localpart_at(text, at, members)));
    }
    found
}

fn full_id_at(text: &str, at: usize, members: &[MemberVm]) -> Option<Mention> {
    let run = |from: usize, accept: fn(char) -> bool| {
        text[from..].find(|c| !accept(c)).map_or(text.len(), |i| from + i)
    };
    let local_end = run(at + 1, is_localpart_char);
    if local_end == at + 1 || !text[local_end..].starts_with(':') {
        return None;
    }
    let host_start = local_end + 1;
    let host_end = run(host_start, |c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    let host = text[host_start..host_end].trim_end_matches(['.', '-']);
    let mut end = host_start + host.len();
    if text[end..].starts_with(':') {
        let port_end = run(end + 1, |c| c.is_ascii_digit());
        if port_end > end + 1 {
            end = port_end;
        }
    }
    let user_id = &text[at..end];
    let member = members.iter().find(|m| m.user_id == user_id);
    // « @alice:merci » n'est pas un identifiant : sans membre correspondant, l'hôte doit ressembler à un serveur.
    if host.is_empty() || (member.is_none() && !host.contains('.') && host != "localhost") {
        return None;
    }
    Some(Mention { range: at..end, user_id: user_id.to_owned(), name: member.map(|m| m.name.clone()) })
}

fn localpart_at(text: &str, at: usize, members: &[MemberVm]) -> Option<Mention> {
    let rest = &text[at + 1..];
    let mut name = &rest[..rest.find(|c| !is_localpart_char(c)).unwrap_or(rest.len())];
    while !name.is_empty() {
        let mut matching = members.iter().filter(|m| localpart(&m.user_id).eq_ignore_ascii_case(name));
        if let Some(member) = matching.next() {
            return matching.next().is_none().then(|| Mention {
                range: at..at + 1 + name.len(),
                user_id: member.user_id.clone(),
                name: Some(member.name.clone()),
            });
        }
        // « Salut @alice. » : le point final est de la ponctuation si « alice. » n'existe pas.
        if name.ends_with(|c: char| c.is_ascii_alphanumeric()) {
            return None;
        }
        name = &name[..name.len() - 1];
    }
    None
}

/// Portion cliquable ou mise en valeur d'un texte affiché.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpanKind {
    /// URL http(s) validée, à ouvrir au clic.
    Link(String),
    /// Mention de l'utilisateur donné.
    Mention(String),
}

/// Texte affichable : une mention par identifiant complet y est raccourcie en `@alice`. Les portions sont triées et
/// disjointes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RichText {
    pub text: String,
    pub spans: Vec<(Range<usize>, SpanKind)>,
}

/// Met en forme `body` : liens, mentions `@…`, et noms d'affichage des utilisateurs `mentioned` (`m.mentions`) — Element
/// écrit « Alice » et non « @alice » dans le corps en texte brut.
pub fn rich_text(body: &str, members: &[MemberVm], mentioned: &[String]) -> RichText {
    let mut marks: Vec<(Range<usize>, SpanKind)> =
        find_links(body).into_iter().map(|(range, url)| (range, SpanKind::Link(url))).collect();
    marks.extend(find_mentions(body, members).into_iter().map(|m| (m.range, SpanKind::Mention(m.user_id))));
    for member in members.iter().filter(|m| !m.name.trim().is_empty() && mentioned.contains(&m.user_id)) {
        for (start, name) in body.match_indices(member.name.as_str()) {
            let range = start..start + name.len();
            let whole_word = !body[..start].ends_with(char::is_alphanumeric)
                && !body[range.end..].starts_with(char::is_alphanumeric);
            if whole_word && marks.iter().all(|(other, _)| range.end <= other.start || other.end <= range.start) {
                marks.push((range, SpanKind::Mention(member.user_id.clone())));
            }
        }
    }
    marks.sort_by_key(|(range, _)| range.start);

    let mut rich = RichText::default();
    let mut copied = 0;
    for (range, kind) in marks {
        rich.text.push_str(&body[copied..range.start]);
        copied = range.end;
        let start = rich.text.len();
        match &kind {
            SpanKind::Mention(user_id) if body[range.clone()] == *user_id => {
                rich.text.push('@');
                rich.text.push_str(localpart(user_id));
            }
            _ => rich.text.push_str(&body[range]),
        }
        rich.spans.push((start..rich.text.len(), kind));
    }
    rich.text.push_str(&body[copied..]);
    rich
}

/// Aperçu d'un message cité : une seule ligne, tronquée.
pub fn quote_preview(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(QUOTE_MAX_CHARS) {
        Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
        None => line,
    }
}

/// Mention en cours de saisie : portion de `text` allant du `@` au curseur, ou `None`.
pub fn mention_query(text: &str, cursor: usize) -> Option<Range<usize>> {
    let before = text.get(..cursor)?;
    let head = before.trim_end_matches(is_localpart_char).strip_suffix('@')?;
    (!head.ends_with(|c: char| c.is_alphanumeric() || is_localpart_char(c))).then_some(head.len()..cursor)
}

/// Membres dont le nom ou la partie locale contient `query` (sans tenir compte de la casse), ceux qui commencent ainsi
/// d'abord, au plus [`MAX_MENTION_SUGGESTIONS`].
pub fn mention_suggestions(members: &[MemberVm], query: &str) -> Vec<MemberVm> {
    let query = query.to_lowercase();
    let mut ranked: Vec<(bool, &MemberVm)> = members
        .iter()
        .filter_map(|member| {
            let (name, local) = (member.name.to_lowercase(), localpart(&member.user_id).to_lowercase());
            let prefix = name.starts_with(&query) || local.starts_with(&query);
            (prefix || name.contains(&query) || local.contains(&query)).then_some((!prefix, member))
        })
        .collect();
    // Tri stable : l'ordre des membres est conservé à rang égal.
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().take(MAX_MENTION_SUGGESTIONS).map(|(_, member)| member.clone()).collect()
}

/// Texte à insérer pour mentionner `member` : `@alice `, ou l'identifiant complet si un autre membre a la même partie locale.
pub fn mention_insertion(members: &[MemberVm], member: &MemberVm) -> String {
    let local = localpart(&member.user_id);
    let ambiguous = members.iter().any(|m| m.user_id != member.user_id && localpart(&m.user_id).eq_ignore_ascii_case(local));
    if ambiguous { format!("{} ", member.user_id) } else { format!("@{local} ") }
}

/// La lettre juste avant `cursor` doit-elle passer en majuscule ? Oui en début de message, et après `.` `!` ou `?` suivi
/// d'un espace ou d'un saut de ligne — l'espace est exigé pour ne pas abîmer `exemple.org` ou `@alice:serveur.fr`.
/// Renvoie la position de la lettre et sa majuscule.
pub fn auto_capital(text: &str, cursor: usize) -> Option<(Range<usize>, String)> {
    let typed = text.get(..cursor)?;
    let letter = typed.chars().next_back().filter(|c| c.is_lowercase())?;
    let before = &typed[..cursor - letter.len_utf8()];
    let sentence = before.trim_end();
    let starts_sentence = sentence.is_empty() || (sentence.len() < before.len() && sentence.ends_with(['.', '!', '?']));
    let upper: String = letter.to_uppercase().collect();
    // « ß » deviendrait « SS » : seules les majuscules d'un caractère sont appliquées.
    (starts_sentence && upper.chars().count() == 1).then_some((before.len()..cursor, upper))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(user_id: &str, name: &str) -> MemberVm {
        MemberVm { user_id: user_id.into(), name: name.into() }
    }

    fn members() -> Vec<MemberVm> {
        vec![member("@alice:x.org", "Alice Martin"), member("@bob:x.org", "Bob"), member("@bob:y.org", "Bob Y"), member("@zoe:localhost", "Zoé")]
    }

    fn links(text: &str) -> Vec<&str> {
        find_links(text).into_iter().map(|(range, _)| &text[range]).collect()
    }

    fn mentions(text: &str) -> Vec<(String, String)> {
        find_mentions(text, &members()).into_iter().map(|m| (text[m.range].to_owned(), m.user_id)).collect()
    }

    fn pair(shown: &str, id: &str) -> (String, String) {
        (shown.into(), id.into())
    }

    #[test]
    fn links_are_found_without_the_surrounding_punctuation() {
        assert_eq!(links("Voir https://a.org/x?y=1#z, puis (http://b.org)."), ["https://a.org/x?y=1#z", "http://b.org"]);
        assert_eq!(links("https://fr.wikipedia.org/wiki/Rust_(langage)"), ["https://fr.wikipedia.org/wiki/Rust_(langage)"]);
        assert_eq!(links("<https://a.org>"), ["https://a.org"]);
        assert_eq!(links("été https://é.fr/ça… fin"), ["https://é.fr/ça"]);
        assert!(links("http https:// http://, xhttp://a.org").is_empty());
    }

    #[test]
    fn only_http_and_https_urls_with_a_host_can_be_opened() {
        assert_eq!(web_url("https://a.org"), Some("https://a.org".into()));
        assert_eq!(web_url("Https://a.org/B"), Some("https://a.org/B".into()), "schéma en minuscules, chemin intact");
        for refused in [
            "file:///etc/passwd", "javascript://a.org/%0aalert(1)", "ftp://a.org", "mailto:a@b.org", "a.org",
            "https://", "https:///x", "https://a.org/x y", "https://a.org/\n--flag", "http://-x", "--flag=http://a.org",
        ] {
            assert_eq!(web_url(refused), None, "{refused}");
        }
        assert!(links("file:///etc/passwd ftp://a.org javascript:alert(1)").is_empty());
    }

    #[test]
    fn a_localpart_or_a_full_id_is_a_mention() {
        assert_eq!(mentions("Salut @alice."), [pair("@alice", "@alice:x.org")]);
        assert_eq!(mentions("@ALICE: viens"), [pair("@ALICE", "@alice:x.org")]);
        assert_eq!(mentions("@alice:merci"), [pair("@alice", "@alice:x.org")]);
        assert_eq!(mentions("(@alice:x.org), @zoe:localhost"), [pair("@alice:x.org", "@alice:x.org"), pair("@zoe:localhost", "@zoe:localhost")]);
        assert_eq!(mentions("@inconnu:z.org."), [pair("@inconnu:z.org", "@inconnu:z.org")]);
        assert_eq!(mentions("@inconnu:z.org:8448 ok"), [pair("@inconnu:z.org:8448", "@inconnu:z.org:8448")]);
    }

    #[test]
    fn unknown_ambiguous_mail_and_url_forms_are_not_mentions() {
        assert!(mentions("@inconnu @ @@ alice").is_empty());
        assert!(mentions("@bob").is_empty(), "deux « bob » : personne n'est notifié au hasard");
        assert_eq!(mentions("@bob:y.org"), [pair("@bob:y.org", "@bob:y.org")]);
        assert!(mentions("ecris a moi@alice.org ou x.@alice").is_empty());
        assert!(mentions("https://matrix.to/#/@alice:x.org https://m.org/@alice").is_empty());
    }

    #[test]
    fn the_displayed_text_shortens_full_ids_and_keeps_ranges_aligned() {
        let rich = rich_text("Été @alice:x.org voir https://a.org", &members(), &[]);
        assert_eq!(rich.text, "Été @alice voir https://a.org");
        let shown: Vec<_> = rich.spans.iter().map(|(range, kind)| (&rich.text[range.clone()], kind.clone())).collect();
        assert_eq!(
            shown,
            [("@alice", SpanKind::Mention("@alice:x.org".into())), ("https://a.org", SpanKind::Link("https://a.org".into()))]
        );
        assert_eq!(rich_text("rien", &members(), &[]), RichText { text: "rien".into(), spans: vec![] });
    }

    #[test]
    fn a_display_name_is_marked_only_when_the_event_mentions_that_user() {
        let body = "Bob: Bobby et Bob";
        assert!(rich_text(body, &members(), &[]).spans.is_empty());
        let rich = rich_text(body, &members(), &["@bob:x.org".to_owned()]);
        assert_eq!(rich.text, body);
        assert_eq!(rich.spans.iter().map(|(range, _)| range.clone()).collect::<Vec<_>>(), [0..3, 14..17]);
    }

    #[test]
    fn the_quote_preview_is_a_single_truncated_line() {
        assert_eq!(quote_preview(" a\n\n b\tc "), "a b c");
        let long = quote_preview(&"é".repeat(200));
        assert_eq!(long.chars().count(), 121);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn the_mention_being_typed_ends_at_the_cursor() {
        assert_eq!(mention_query("@", 1), Some(0..1));
        assert_eq!(mention_query("été @al", 9), Some(6..9));
        assert_eq!(mention_query("@alice suite", 3), Some(0..3));
        assert_eq!(mention_query("@alice suite", 12), None);
        assert_eq!(mention_query("moi@al", 6), None);
        assert_eq!(mention_query("https://m.org/@al", 17), None);
        assert_eq!(mention_query("é", 1), None, "curseur hors frontière : pas de panique");
    }

    #[test]
    fn suggestions_match_names_and_localparts_prefixes_first() {
        let ids = |query: &str| mention_suggestions(&members(), query).into_iter().map(|m| m.user_id).collect::<Vec<_>>();
        assert_eq!(ids("AL"), ["@alice:x.org"]);
        assert_eq!(ids("bo"), ["@bob:x.org", "@bob:y.org"]);
        assert_eq!(ids("o"), ["@bob:x.org", "@bob:y.org", "@zoe:localhost"]);
        assert_eq!(ids("mart"), ["@alice:x.org"]);
        assert!(ids("xyz").is_empty());
        let many: Vec<_> = (0..20).map(|n| member(&format!("@u{n}:x"), "U")).collect();
        assert_eq!(mention_suggestions(&many, "").len(), MAX_MENTION_SUGGESTIONS);
        assert_eq!(mention_suggestions(&[member("@xal:x", "x"), member("@al:x", "y")], "al")[0].user_id, "@al:x");
    }

    #[test]
    fn an_ambiguous_member_is_inserted_with_the_full_id() {
        let all = members();
        assert_eq!(mention_insertion(&all, &all[0]), "@alice ");
        assert_eq!(mention_insertion(&all, &all[2]), "@bob:y.org ");
    }

    #[test]
    fn a_letter_starting_a_sentence_is_capitalized() {
        let capital = |text: &str| auto_capital(text, text.len());
        assert_eq!(capital("b"), Some((0..1, "B".into())));
        assert_eq!(capital("  é"), Some((2..4, "É".into())));
        for text in ["Oui. b", "Oui ! b", "Quoi ?\nb"] {
            assert_eq!(capital(text), Some((text.len() - 1..text.len(), "B".into())), "{text}");
        }
        assert_eq!(auto_capital("b suite", 1), Some((0..1, "B".into())), "au curseur, pas en fin de texte");
    }

    #[test]
    fn urls_ids_and_ordinary_words_are_not_capitalized() {
        for text in ["", "B", "1", "bo", "Oui b", "Oui, b", "exemple.o", "@a", "@alice:x.o", "ß", "Oui. "] {
            assert_eq!(auto_capital(text, text.len()), None, "{text}");
        }
    }
}
