//! Messages mis en forme : arbre de blocs typé, lu depuis du Markdown (GFM), réécrit en HTML pour l'envoi, résumé sur une ligne.
//!
//! L'interface ne voit que ces types : aucun HTML brut ne l'atteint, et un lien y est toujours http(s) ([`web_url`]).

use std::collections::HashMap;

use crate::text::{find_mentions, rich_text, web_url, MemberVm, SpanKind};
use markdown::mdast::Node;
use markdown::{Constructs, ParseOptions};

/// Imbrication maximale des citations et des listes ; au-delà, le contenu remonte d'un niveau (il n'est pas perdu).
pub const MAX_NESTING: usize = 16;
/// Au-delà de ces bornes, le Markdown n'est pas analysé (texte brut). Un événement Matrix ne dépasse pas 64 Kio.
const MAX_SOURCE_BYTES: usize = 64 * 1024;
const MAX_SOURCE_LINES: usize = 500;
/// Citations et listes ouvertes sur une même ligne, et crochets ou emphases dans un même paragraphe (voir [`is_reasonable`]).
const MAX_CONTAINERS: usize = 64;
const MAX_INLINE_MARKS: usize = 256;
/// Longueur du résumé sur une ligne : bien plus large que la timeline, sans mettre en page un message entier.
const PREVIEW_MAX_CHARS: usize = 300;

/// Mise en forme d'une portion de texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
}

/// Portion de texte de même style ; `\n` y est un saut de ligne voulu.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Span {
    pub text: String,
    pub style: Style,
    /// Adresse http(s) à ouvrir au clic.
    pub link: Option<String>,
}

impl Span {
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }
}

/// Bloc d'un message mis en forme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Paragraph(Vec<Span>),
    /// Titre de niveau 1 à 6.
    Heading(u8, Vec<Span>),
    Code { language: Option<String>, text: String },
    Quote(Vec<Block>),
    /// Liste ; `start` : numéro du premier élément, `None` pour une liste à puces.
    List { start: Option<u32>, items: Vec<Vec<Block>> },
    /// Tableau ; `header` est vide si la source n'a pas d'en-tête.
    Table { header: Vec<Vec<Span>>, rows: Vec<Vec<Vec<Span>>> },
    Rule,
}

/// Début du lien d'une mention, celui qu'Element affiche en pastille.
const MENTION_LINK: &str = "https://matrix.to/#/@";

/// `link` désigne-t-il un utilisateur ? La portion s'affiche alors comme une mention, pas comme un lien.
pub fn is_mention_link(link: &str) -> bool {
    link.starts_with(MENTION_LINK)
}

fn mention_link(user_id: &str) -> String {
    format!("https://matrix.to/#/{}", user_id.replace('/', "%2F"))
}

/// Portions affichées, où liens et mentions écrits en texte brut sont reconnus comme dans [`rich_text`] (hors code).
pub fn mention_spans(spans: Vec<Span>, members: &[MemberVm], mentioned: &[String]) -> Vec<Span> {
    let mut out = Vec::new();
    for span in spans {
        if span.style.code || span.link.is_some() {
            out.push(span);
            continue;
        }
        let rich = rich_text(&span.text, members, mentioned);
        let mut copied = 0;
        for (range, kind) in rich.spans {
            push_text(&mut out, &rich.text[copied..range.start], span.style, None);
            copied = range.end;
            let link = match kind {
                SpanKind::Link(url) => url,
                SpanKind::Mention(user_id) => mention_link(&user_id),
            };
            push_text(&mut out, &rich.text[range], span.style, Some(&link));
        }
        push_text(&mut out, &rich.text[copied..], span.style, None);
    }
    out
}

/// Remplace chaque mention des blocs (hors code et liens) par le nom du membre, lié à son profil ; `found` reçoit leurs identifiants.
fn link_mentions(blocks: &mut [Block], members: &[MemberVm], found: &mut Vec<String>) {
    for block in blocks {
        match block {
            Block::Paragraph(spans) | Block::Heading(_, spans) => link_span_mentions(spans, members, found),
            Block::Quote(blocks) => link_mentions(blocks, members, found),
            Block::List { items, .. } => items.iter_mut().for_each(|item| link_mentions(item, members, found)),
            Block::Table { header, rows } => {
                header.iter_mut().chain(rows.iter_mut().flatten()).for_each(|cell| link_span_mentions(cell, members, found));
            }
            Block::Code { .. } | Block::Rule => {}
        }
    }
}

fn link_span_mentions(spans: &mut Vec<Span>, members: &[MemberVm], found: &mut Vec<String>) {
    for span in std::mem::take(spans) {
        if span.style.code || span.link.is_some() {
            spans.push(span);
            continue;
        }
        let mut copied = 0;
        for mention in find_mentions(&span.text, members) {
            push_text(spans, &span.text[copied..mention.range.start], span.style, None);
            copied = mention.range.end;
            let label = mention.name.as_deref().unwrap_or(&mention.user_id);
            push_text(spans, label, span.style, Some(&mention_link(&mention.user_id)));
            found.push(mention.user_id);
        }
        push_text(spans, &span.text[copied..], span.style, None);
    }
}

/// Ajoute `text` à `spans`, fusionné avec la portion précédente si le style et le lien sont les mêmes.
fn push_text(spans: &mut Vec<Span>, text: &str, style: Style, link: Option<&str>) {
    if text.is_empty() {
        return;
    }
    match spans.last_mut() {
        Some(last) if last.style == style && last.link.as_deref() == link => last.text.push_str(text),
        _ => spans.push(Span { text: text.to_owned(), style, link: link.map(str::to_owned) }),
    }
}

/// Le texte peut-il être confié à l'analyseur ? Il est récursif (un message piégé, `>>>>…`, épuiserait la pile) et son temps
/// croît avec le carré du nombre de lignes : on borne la taille, les lignes et ce qui peut s'imbriquer.
fn is_reasonable(source: &str) -> bool {
    // Conteneurs ouverts en tête de ligne : chaque `>`, et chaque puce ou numéro suivi d'un espace.
    let containers = |line: &str| {
        let head = line.find(|c: char| !(c.is_whitespace() || c.is_ascii_digit() || ">*+-.)".contains(c))).map_or(line, |end| &line[..end]);
        head.matches('>').count() + ["* ", "+ ", "- ", ". ", ") "].iter().map(|mark| head.matches(mark).count()).sum::<usize>()
    };
    let inline = |part: &str| part.matches('[').count().max(part.matches(['*', '_', '~']).count() / 4);
    source.len() <= MAX_SOURCE_BYTES
        && source.lines().count() <= MAX_SOURCE_LINES
        && source.lines().all(|line| containers(line) <= MAX_CONTAINERS)
        && source.split("\n\n").all(|part| inline(part) <= MAX_INLINE_MARKS)
}

/// Blocs de `source`, lue comme du Markdown GFM. Le HTML écrit dans la source reste du texte. Une source trop imbriquée pour
/// l'analyseur donne un seul paragraphe de texte brut.
pub fn markdown_blocks(source: &str) -> Vec<Block> {
    let options = ParseOptions {
        constructs: Constructs {
            html_flow: false,
            html_text: false,
            gfm_footnote_definition: false,
            gfm_label_start_footnote: false,
            ..Constructs::gfm()
        },
        ..ParseOptions::gfm()
    };
    let tree = is_reasonable(source).then(|| markdown::to_mdast(source, &options).ok()).flatten();
    let Some(tree) = tree else {
        return vec![Block::Paragraph(vec![Span::plain(source)])];
    };
    let mut definitions = HashMap::new();
    collect_definitions(&tree, &mut definitions);
    let mut blocks = Vec::new();
    push_blocks(tree.children().map_or(&[], Vec::as_slice), &definitions, 0, &mut blocks);
    blocks
}

fn collect_definitions(node: &Node, found: &mut HashMap<String, String>) {
    if let Node::Definition(definition) = node {
        found.entry(definition.identifier.clone()).or_insert_with(|| definition.url.clone());
    }
    for child in node.children().into_iter().flatten() {
        collect_definitions(child, found);
    }
}

fn push_blocks(nodes: &[Node], definitions: &HashMap<String, String>, depth: usize, out: &mut Vec<Block>) {
    let spans = |nodes: &[Node]| {
        let mut spans = Vec::new();
        push_spans(nodes, definitions, Style::default(), None, &mut spans);
        spans
    };
    let nested = |nodes: &[Node]| {
        let mut blocks = Vec::new();
        push_blocks(nodes, definitions, depth + 1, &mut blocks);
        blocks
    };
    for node in nodes {
        match node {
            Node::Paragraph(p) => out.push(Block::Paragraph(spans(&p.children))),
            Node::Heading(h) => out.push(Block::Heading(h.depth.clamp(1, 6), spans(&h.children))),
            Node::Code(code) => out.push(Block::Code { language: code.lang.clone(), text: code.value.clone() }),
            Node::ThematicBreak(_) => out.push(Block::Rule),
            Node::Blockquote(quote) if depth < MAX_NESTING => out.push(Block::Quote(nested(&quote.children))),
            Node::List(list) if depth < MAX_NESTING => {
                let items = list.children.iter().filter_map(|item| {
                    let Node::ListItem(item) = item else { return None };
                    let mut blocks = nested(&item.children);
                    if let Some(checked) = item.checked {
                        let mark = Span::plain(if checked { "☑ " } else { "☐ " });
                        match blocks.first_mut() {
                            Some(Block::Paragraph(spans)) => spans.insert(0, mark),
                            _ => blocks.insert(0, Block::Paragraph(vec![mark])),
                        }
                    }
                    Some(blocks)
                });
                out.push(Block::List { start: list.ordered.then(|| list.start.unwrap_or(1)), items: items.collect() });
            }
            Node::Table(table) => {
                let mut rows = table.children.iter().map(|row| {
                    row.children().into_iter().flatten().map(|cell| spans(cell.children().map_or(&[], Vec::as_slice))).collect()
                });
                out.push(Block::Table { header: rows.next().unwrap_or_default(), rows: rows.collect() });
            }
            Node::Definition(_) => {}
            // Trop profond : le contenu continue dans le bloc courant.
            other => push_blocks(other.children().map_or(&[], Vec::as_slice), definitions, depth, out),
        }
    }
}

fn push_spans(nodes: &[Node], definitions: &HashMap<String, String>, style: Style, link: Option<&str>, out: &mut Vec<Span>) {
    for node in nodes {
        let children = node.children().map_or(&[][..], Vec::as_slice);
        match node {
            Node::Text(text) => push_text(out, &text.value, style, link),
            Node::InlineCode(code) => push_text(out, &code.value, Style { code: true, ..style }, link),
            Node::Break(_) => push_text(out, "\n", style, link),
            Node::Strong(_) => push_spans(children, definitions, Style { bold: true, ..style }, link, out),
            Node::Emphasis(_) => push_spans(children, definitions, Style { italic: true, ..style }, link, out),
            Node::Delete(_) => push_spans(children, definitions, Style { strike: true, ..style }, link, out),
            Node::Link(target) => push_spans(children, definitions, style, web_url(&target.url).as_deref(), out),
            Node::LinkReference(target) => {
                let url = definitions.get(&target.identifier).and_then(|url| web_url(url));
                push_spans(children, definitions, style, url.as_deref(), out);
            }
            // Une image distante n'est jamais chargée (elle révélerait la lecture du message) : son texte mène à l'adresse.
            Node::Image(image) => {
                let alt = if image.alt.is_empty() { &image.url } else { &image.alt };
                push_text(out, alt, style, web_url(&image.url).as_deref());
            }
            Node::ImageReference(image) => push_text(out, &image.alt, style, link),
            _ => push_spans(children, definitions, style, link, out),
        }
    }
}

/// `blocks`, ou rien s'ils n'apportent rien de plus que le texte brut `body` (un seul paragraphe sans mise en forme).
pub fn trim_blocks(blocks: Vec<Block>, body: &str) -> Vec<Block> {
    match blocks.as_slice() {
        [Block::Paragraph(spans)] => match spans.as_slice() {
            [] => Vec::new(),
            [only] if *only == Span::plain(body.trim()) && !only.text.contains('\n') => Vec::new(),
            _ => blocks,
        },
        _ => blocks,
    }
}

/// Mise en forme d'un message reçu sans HTML : son corps est du Markdown, comme pour le client web. Vide : texte brut.
pub fn message_blocks(body: &str) -> Vec<Block> {
    trim_blocks(markdown_blocks(body), body)
}

/// `formatted_body` à envoyer pour la saisie Markdown `source`, entièrement produit et échappé ici ; `None` si le texte n'a pas
/// de mise en forme ni de mention (il part alors en texte brut). Second élément : les utilisateurs mentionnés.
pub fn formatted_message(source: &str, members: &[MemberVm]) -> (Option<String>, Vec<String>) {
    let mut blocks = markdown_blocks(source);
    let ordinary = |span: &Span| {
        span.style == Style::default() && span.link.as_ref().is_none_or(|url| url.trim_end_matches('/') == span.text.trim_end_matches('/'))
    };
    let plain = blocks.iter().all(|block| matches!(block, Block::Paragraph(spans) if spans.iter().all(ordinary)));
    // « \*a\* » n'a pas de style mais ne se lit pas comme il est écrit : la forme HTML part aussi.
    let letters = |text: &str| text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let shown: String = blocks.iter().map(|block| match block {
        Block::Paragraph(spans) => spans.iter().map(|span| letters(&span.text)).collect(),
        _ => String::new(),
    }).collect();
    let formatted = !blocks.is_empty() && !(plain && shown == letters(source));
    let mut mentioned = Vec::new();
    link_mentions(&mut blocks, members, &mut mentioned);
    if !formatted && mentioned.is_empty() {
        return (None, mentioned);
    }
    let mut html = String::new();
    write_blocks(&blocks, blocks.len() > 1, &mut html);
    (Some(html), mentioned)
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

/// `wrap` : entoure les paragraphes de `<p>` (inutile pour un paragraphe seul ou un élément de liste simple).
fn write_blocks(blocks: &[Block], wrap: bool, out: &mut String) {
    for block in blocks {
        match block {
            Block::Paragraph(spans) if wrap => write_element("p", out, |out| write_spans(spans, out)),
            Block::Paragraph(spans) => write_spans(spans, out),
            Block::Heading(level, spans) => write_element(&format!("h{level}"), out, |out| write_spans(spans, out)),
            Block::Code { language, text } => {
                out.push_str("<pre><code");
                if let Some(language) = language {
                    out.push_str(" class=\"language-");
                    escape(language, out);
                    out.push('"');
                }
                out.push('>');
                escape(text, out);
                out.push_str("\n</code></pre>");
            }
            Block::Quote(blocks) => write_element("blockquote", out, |out| write_blocks(blocks, true, out)),
            Block::List { start, items } => {
                let tag = if start.is_some() { "ol" } else { "ul" };
                match start {
                    Some(start) if *start != 1 => out.push_str(&format!("<ol start=\"{start}\">")),
                    _ => out.push_str(&format!("<{tag}>")),
                }
                for item in items {
                    let paragraphs = item.iter().filter(|block| matches!(block, Block::Paragraph(_))).count();
                    write_element("li", out, |out| write_blocks(item, paragraphs > 1, out));
                }
                out.push_str(&format!("</{tag}>"));
            }
            Block::Table { header, rows } => write_element("table", out, |out| {
                let row = |tag: &str, cells: &[Vec<Span>], out: &mut String| {
                    write_element("tr", out, |out| cells.iter().for_each(|cell| write_element(tag, out, |out| write_spans(cell, out))));
                };
                if !header.is_empty() {
                    write_element("thead", out, |out| row("th", header, out));
                }
                write_element("tbody", out, |out| rows.iter().for_each(|cells| row("td", cells, out)));
            }),
            Block::Rule => out.push_str("<hr>"),
        }
    }
}

fn write_element(tag: &str, out: &mut String, content: impl FnOnce(&mut String)) {
    out.push_str(&format!("<{tag}>"));
    content(out);
    out.push_str(&format!("</{tag}>"));
}

fn write_spans(spans: &[Span], out: &mut String) {
    for span in spans {
        let Style { bold, italic, strike, code } = span.style;
        let tags = [(bold, "strong"), (italic, "em"), (strike, "del"), (code, "code")];
        if let Some(url) = &span.link {
            out.push_str("<a href=\"");
            escape(url, out);
            out.push_str("\">");
        }
        tags.iter().filter(|(on, _)| *on).for_each(|(_, tag)| out.push_str(&format!("<{tag}>")));
        let mut text = String::new();
        escape(&span.text, &mut text);
        out.push_str(&text.replace('\n', "<br>"));
        tags.iter().rev().filter(|(on, _)| *on).for_each(|(_, tag)| out.push_str(&format!("</{tag}>")));
        if span.link.is_some() {
            out.push_str("</a>");
        }
    }
}

/// Le message perd-il quelque chose sur une seule ligne ? Tout sauf un paragraphe unique sans saut de ligne.
pub fn needs_full_view(blocks: &[Block]) -> bool {
    match blocks {
        [] => false,
        [Block::Paragraph(spans)] => spans.iter().any(|span| span.text.contains('\n')),
        _ => true,
    }
}

/// Résumé d'un message sur une ligne, pour la timeline : styles et liens conservés, blocs mis bout à bout, longueur bornée.
pub fn preview(blocks: &[Block]) -> Vec<Span> {
    bounded_preview(blocks).0
}

/// Le résumé est-il tronqué à [`PREVIEW_MAX_CHARS`] (donc suivi de « … ») ? Alors la ligne ne dit pas tout, quelle que soit sa largeur.
pub fn preview_is_cut(blocks: &[Block]) -> bool {
    bounded_preview(blocks).1
}

fn bounded_preview(blocks: &[Block]) -> (Vec<Span>, bool) {
    let mut spans = Vec::new();
    push_preview(blocks, &mut spans);
    let mut left = PREVIEW_MAX_CHARS;
    let mut line: Vec<Span> = Vec::new();
    for span in spans {
        let text = span.text.replace('\n', " ");
        match text.char_indices().nth(left) {
            Some((cut, _)) => {
                push_text(&mut line, &text[..cut], span.style, span.link.as_deref());
                push_text(&mut line, "…", Style::default(), None);
                return (line, true);
            }
            None => {
                left -= text.chars().count();
                push_text(&mut line, &text, span.style, span.link.as_deref());
            }
        }
    }
    (line, false)
}

fn push_preview(blocks: &[Block], out: &mut Vec<Span>) {
    let note = |text: &str, out: &mut Vec<Span>| push_text(out, text, Style::default(), None);
    let copy = |spans: &[Span], bold: bool, out: &mut Vec<Span>| {
        for span in spans {
            push_text(out, &span.text, Style { bold: bold || span.style.bold, ..span.style }, span.link.as_deref());
        }
    };
    for (n, block) in blocks.iter().enumerate() {
        if n > 0 {
            note("  ", out);
        }
        match block {
            Block::Paragraph(spans) => copy(spans, false, out),
            Block::Heading(_, spans) => copy(spans, true, out),
            Block::Code { text, .. } => {
                let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
                push_text(out, lines.next().unwrap_or_default(), Style { code: true, ..Style::default() }, None);
                if lines.next().is_some() {
                    note(" …", out);
                }
            }
            Block::Quote(blocks) => {
                note("│ ", out);
                push_preview(blocks, out);
            }
            Block::List { start, items } => {
                for (i, item) in items.iter().enumerate() {
                    let gap = if i > 0 { "  " } else { "" };
                    note(&format!("{gap}{} ", list_marker(*start, i)), out);
                    push_preview(item, out);
                }
            }
            Block::Table { header, rows } => {
                let (first, more) = match header.as_slice() {
                    [] => (rows.first().map_or(&[][..], Vec::as_slice), rows.len() > 1),
                    header => (header, !rows.is_empty()),
                };
                for (i, cell) in first.iter().enumerate() {
                    if i > 0 {
                        note(" | ", out);
                    }
                    copy(cell, !header.is_empty(), out);
                }
                if more {
                    note(" …", out);
                }
            }
            Block::Rule => note("―", out),
        }
    }
}

/// Marqueur du `index`-ième élément d'une liste : `•`, ou son numéro.
pub fn list_marker(start: Option<u32>, index: usize) -> String {
    match start {
        Some(start) => format!("{}.", u64::from(start) + index as u64),
        None => "•".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(source: &str) -> Option<String> {
        formatted_message(source, &[]).0
    }

    fn styled(text: &str, style: Style) -> Span {
        Span { style, ..Span::plain(text) }
    }

    const BOLD: Style = Style { bold: true, italic: false, strike: false, code: false };
    const ITALIC: Style = Style { italic: true, bold: false, strike: false, code: false };
    const STRIKE: Style = Style { strike: true, bold: false, italic: false, code: false };
    const CODE: Style = Style { code: true, bold: false, italic: false, strike: false };

    fn paragraph(text: &str) -> Block {
        Block::Paragraph(vec![Span::plain(text)])
    }

    fn line(blocks: &[Block]) -> String {
        preview(blocks).into_iter().map(|span| span.text).collect()
    }

    #[test]
    fn inline_styles_and_links_become_typed_spans() {
        assert_eq!(
            markdown_blocks("a **b** *c* ~~d~~ `e` [f](https://x.org/y)"),
            [Block::Paragraph(vec![
                Span::plain("a "),
                styled("b", BOLD),
                Span::plain(" "),
                styled("c", ITALIC),
                Span::plain(" "),
                styled("d", STRIKE),
                Span::plain(" "),
                styled("e", CODE),
                Span::plain(" "),
                Span { link: Some("https://x.org/y".into()), ..Span::plain("f") },
            ])]
        );
    }

    #[test]
    fn every_gfm_block_is_recognized() {
        let source = "# Titre\n\n- un\n- [x] fait\n\n3. trois\n4. quatre\n\n> cité\n\n```rust\nfn a() {}\n```\n\n| h |\n|---|\n| c |\n\n---";
        assert_eq!(
            markdown_blocks(source),
            [
                Block::Heading(1, vec![Span::plain("Titre")]),
                Block::List {
                    start: None,
                    items: vec![vec![paragraph("un")], vec![Block::Paragraph(vec![Span::plain("☑ "), Span::plain("fait")])]],
                },
                Block::List { start: Some(3), items: vec![vec![paragraph("trois")], vec![paragraph("quatre")]] },
                Block::Quote(vec![paragraph("cité")]),
                Block::Code { language: Some("rust".into()), text: "fn a() {}".into() },
                Block::Table { header: vec![vec![Span::plain("h")]], rows: vec![vec![vec![Span::plain("c")]]] },
                Block::Rule,
            ]
        );
    }

    #[test]
    fn html_in_markdown_stays_text_and_unsafe_links_lose_their_target() {
        assert_eq!(markdown_blocks("<script>alert(1)</script>"), [paragraph("<script>alert(1)</script>")]);
        for url in ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,x", "mailto:a@b.c", "https://", "//x.org"] {
            assert_eq!(markdown_blocks(&format!("[clic]({url})")), [paragraph("clic")], "{url}");
            assert_eq!(web_url(url), None, "{url}");
        }
        assert_eq!(web_url("HTTPS://x.org/A"), Some("https://x.org/A".into()));
        assert_eq!(
            markdown_blocks("![chat](https://x.org/c.png)"),
            [Block::Paragraph(vec![Span { link: Some("https://x.org/c.png".into()), ..Span::plain("chat") }])],
            "une image distante n'est qu'un lien"
        );
    }

    #[test]
    fn hostile_nesting_neither_overflows_the_stack_nor_loses_the_text() {
        let nested_list: String = (0..250).map(|n| format!("{}- a\n", "  ".repeat(n))).collect();
        for source in [
            ">".repeat(60_000), "> ".repeat(30_000), "- ".repeat(30_000), "1. ".repeat(20_000), "[".repeat(60_000), "![".repeat(30_000),
            "*a **b ".repeat(8_000), "*".repeat(60_000), "a\n".repeat(30_000), nested_list, ">".repeat(64), "- ".repeat(64), "[".repeat(256),
        ] {
            // Pile d'un fil Tokio (2 Mio) : c'est là que les messages reçus sont analysés.
            let blocks = std::thread::Builder::new().stack_size(2 << 20).spawn(move || markdown_blocks(&source)).expect("fil").join();
            assert!(!blocks.expect("pas de panique").is_empty());
        }
        fn depth(blocks: &[Block]) -> usize {
            blocks.iter().map(|block| if let Block::Quote(inner) = block { 1 + depth(inner) } else { 0 }).max().unwrap_or(0)
        }
        let deep = markdown_blocks(&format!("{} fin", ">".repeat(60)));
        assert_eq!(depth(&deep), MAX_NESTING);
        assert!(line(&deep).ends_with("fin"), "le contenu trop profond remonte, il n'est pas perdu");
    }

    #[test]
    fn a_plain_message_has_no_blocks_and_is_sent_without_html() {
        for text in ["bonjour", "2 * 3 * 4 = 24", "snake_case_name", "a < b & c", "  espaces  "] {
            assert_eq!(message_blocks(text), [], "{text}");
            assert_eq!(html(text), None, "{text}");
        }
        assert_eq!(html("un\n\ndeux\ntrois"), None, "des paragraphes ordinaires se lisent en texte brut");
        assert_eq!(html("voir https://x.org"), None, "les clients détectent seuls une adresse nue");
        assert_eq!(html("   "), None);
        assert!(needs_full_view(&message_blocks("un\ndeux")), "mais un saut de ligne ne tient pas sur une ligne");
    }

    #[test]
    fn the_sent_html_is_built_from_matrix_tags_and_escaped() {
        let html = |source: &str| html(source).expect("mis en forme");
        assert_eq!(html("**a <b> & \"c\"**"), "<strong>a &lt;b&gt; &amp; &quot;c&quot;</strong>");
        assert_eq!(html("*a*\nb"), "<em>a</em><br>b");
        assert_eq!(html("## T\n\ntexte"), "<h2>T</h2><p>texte</p>");
        assert_eq!(html("[a](https://x.org/?b=1&c=2)"), "<a href=\"https://x.org/?b=1&amp;c=2\">a</a>");
        assert_eq!(html("[a](javascript:x)"), "a", "la cible refusée n'est pas envoyée");
        assert_eq!(html("```js\"x\na<b\n```"), "<pre><code class=\"language-js&quot;x\">a&lt;b\n</code></pre>");
        assert_eq!(html("2. a\n3. b"), "<ol start=\"2\"><li>a</li><li>b</li></ol>");
        assert_eq!(html("- a\n  - b"), "<ul><li>a<ul><li>b</li></ul></li></ul>");
        assert_eq!(html("> a"), "<blockquote><p>a</p></blockquote>");
        assert_eq!(
            html("|h|\n|-|\n|~~c~~|"),
            "<table><thead><tr><th>h</th></tr></thead><tbody><tr><td><del>c</del></td></tr></tbody></table>"
        );
        assert_eq!(html("\\*a\\*"), "*a*", "un caractère protégé ne se lit pas comme il est écrit");
        assert!(!html("**x** <script>alert(1)</script>").contains("<script"));
    }

    #[test]
    fn the_preview_is_one_bounded_line() {
        let source = "# Titre\n\n- a\n- b\n\n1. c\n\n> d\n\n```\n\nx = 1\ny\n```\n\n|h|i|\n|-|-|\n|j|k|";
        assert_eq!(line(&markdown_blocks(source)), "Titre  • a  • b  1. c  │ d  x = 1 …  h | i …");
        assert_eq!(preview(&markdown_blocks("# Titre"))[0].style, BOLD);
        let long = line(&markdown_blocks(&"é ".repeat(1_000)));
        assert_eq!(long.chars().count(), PREVIEW_MAX_CHARS + 1);
        assert!(!needs_full_view(&markdown_blocks("**court**")) && needs_full_view(&markdown_blocks("# T")));
    }

    #[test]
    fn a_preview_cut_at_the_limit_is_reported_but_one_that_just_fits_is_not() {
        let exact = "a".repeat(PREVIEW_MAX_CHARS);
        assert!(!preview_is_cut(&markdown_blocks(&format!("**{exact}**"))));
        assert!(preview_is_cut(&markdown_blocks(&format!("**{exact}b**"))));
        assert!(!preview_is_cut(&[]));
    }
}
