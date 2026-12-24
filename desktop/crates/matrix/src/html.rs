//! `formatted_body` reçu → blocs typés du domaine. Liste blanche : seuls les éléments de la spécification Matrix que l'on sait
//! afficher ont un effet, tout attribut est ignoré sauf `href` (http et https), `start` et `class="language-…"`. Aucun HTML
//! n'est transmis à l'interface.

use domain::{web_url, Block, Span, Style, MAX_NESTING};
use matrix_sdk::ruma::events::room::message::{FormattedBody, MessageFormat, MessageType};
use matrix_sdk::ruma::html::{Children, ElementData, Html, NodeRef};

/// Profondeur d'éléments lue, celle que la spécification recommande.
const MAX_DEPTH: usize = 100;
/// Éléments supprimés **avec leur contenu** : ce qu'ils contiennent n'est pas du texte à lire (ou répète le message cité).
const DROPPED: [&str; 14] = [
    "script", "style", "head", "title", "template", "noscript", "iframe", "object", "embed", "svg", "math", "textarea", "select", "mx-reply",
];

/// Mise en forme d'un message : son HTML s'il en a, sinon son corps lu comme du Markdown (ce que fait le client web). Vide : le
/// corps brut suffit.
pub(crate) fn message_format(message: &MessageType) -> Vec<Block> {
    let (body, formatted) = match message {
        MessageType::Text(content) => (&content.body, &content.formatted),
        MessageType::Notice(content) => (&content.body, &content.formatted),
        MessageType::Emote(content) => (&content.body, &content.formatted),
        _ => return Vec::new(),
    };
    let html = |formatted: &FormattedBody| (formatted.format == MessageFormat::Html).then(|| html_blocks(&formatted.body));
    match formatted.as_ref().and_then(html) {
        Some(blocks) if !blocks.is_empty() => domain::trim_blocks(blocks, body),
        _ => domain::message_blocks(body),
    }
}

fn html_blocks(html: &str) -> Vec<Block> {
    let mut reader = Reader::default();
    reader.children(Html::parse(html).children(), Context::default());
    reader.finish()
}

#[derive(Clone, Default)]
struct Context {
    style: Style,
    link: Option<String>,
    /// Éléments ouverts, et parmi eux citations et listes.
    depth: usize,
    nesting: usize,
}

/// Construit des blocs au fil du parcours ; `line` est le paragraphe en cours.
#[derive(Default)]
struct Reader {
    blocks: Vec<Block>,
    line: Vec<Span>,
}

impl Reader {
    fn finish(mut self) -> Vec<Block> {
        self.end_paragraph();
        self.blocks
    }

    /// Tout le texte d'un titre ou d'une cellule, sur une seule ligne de portions.
    fn spans(children: Children, context: Context) -> Vec<Span> {
        let mut reader = Self::default();
        reader.children(children, context);
        let mut spans = Vec::new();
        for (n, block) in reader.finish().into_iter().enumerate() {
            if n > 0 {
                spans.push(Span::plain(" "));
            }
            match block {
                Block::Paragraph(line) | Block::Heading(_, line) => spans.extend(line),
                other => spans.extend(domain::preview(&[other])),
            }
        }
        spans
    }

    fn nested(children: Children, context: Context) -> Vec<Block> {
        let mut reader = Self::default();
        reader.children(children, Context { style: Style::default(), link: None, nesting: context.nesting + 1, ..context });
        reader.finish()
    }

    fn end_paragraph(&mut self) {
        while let Some(last) = self.line.last_mut() {
            last.text.truncate(last.text.trim_end().len());
            if !last.text.is_empty() {
                break;
            }
            self.line.pop();
        }
        if !self.line.is_empty() {
            self.blocks.push(Block::Paragraph(std::mem::take(&mut self.line)));
        }
    }

    fn block(&mut self, block: Block) {
        self.end_paragraph();
        self.blocks.push(block);
    }

    fn push(&mut self, text: &str, context: &Context) {
        if text.is_empty() {
            return;
        }
        match self.line.last_mut() {
            Some(last) if last.style == context.style && last.link == context.link => last.text.push_str(text),
            _ => self.line.push(Span { text: text.to_owned(), style: context.style, link: context.link.clone() }),
        }
    }

    /// Texte hors `<pre>` : les blancs consécutifs ne comptent que pour une espace, et aucune en début de ligne.
    fn text(&mut self, text: &str, context: &Context) {
        let mut collapsed = String::new();
        for c in text.chars() {
            let blank = c.is_ascii_whitespace();
            let before = collapsed.chars().next_back().or_else(|| self.line.last()?.text.chars().next_back());
            if !blank {
                collapsed.push(c);
            } else if !before.is_none_or(|c| c == ' ' || c == '\n') {
                collapsed.push(' ');
            }
        }
        self.push(&collapsed, context);
    }

    fn children(&mut self, children: Children, context: Context) {
        for node in children {
            if let Some(text) = node.as_text() {
                self.text(&text.borrow(), &context);
            } else if let Some(element) = node.as_element().filter(|_| context.depth < MAX_DEPTH) {
                self.element(&node, element, Context { depth: context.depth + 1, ..context.clone() });
            }
        }
    }

    fn element(&mut self, node: &NodeRef, element: &ElementData, mut context: Context) {
        let name = element.name.local.as_ref();
        let children = node.children();
        match name {
            _ if DROPPED.contains(&name) => {}
            "br" => self.push("\n", &context),
            "hr" => self.block(Block::Rule),
            "strong" | "b" => {
                context.style.bold = true;
                self.children(children, context);
            }
            "em" | "i" => {
                context.style.italic = true;
                self.children(children, context);
            }
            "del" | "s" | "strike" => {
                context.style.strike = true;
                self.children(children, context);
            }
            "code" => {
                context.style.code = true;
                self.children(children, context);
            }
            "a" => {
                context.link = attribute(element, "href").and_then(|url| web_url(&url));
                self.children(children, context);
            }
            // Une image n'est jamais chargée depuis le texte d'un message : on n'en garde que la description.
            "img" => self.text(&attribute(element, "alt").unwrap_or_default(), &context),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name.as_bytes()[1] - b'0';
                self.block(Block::Heading(level, Self::spans(children, context)));
            }
            "pre" => {
                let language = children
                    .filter_map(|child| attribute(child.as_element()?, "class"))
                    .find_map(|class| class.split_whitespace().find_map(|class| class.strip_prefix("language-").map(str::to_owned)));
                let mut text = String::new();
                raw_text(node, context.depth, &mut text);
                self.block(Block::Code { language, text: text.trim_end_matches('\n').to_owned() });
            }
            "blockquote" if context.nesting < MAX_NESTING => self.block(Block::Quote(Self::nested(children, context))),
            "ul" | "ol" if context.nesting < MAX_NESTING => {
                let start = (name == "ol").then(|| attribute(element, "start").and_then(|n| n.parse().ok()).unwrap_or(1));
                let items = children
                    .filter(|child| child.as_element().is_some_and(|child| child.name.local.as_ref() == "li"))
                    .map(|item| Self::nested(item.children(), context.clone()))
                    .collect();
                self.block(Block::List { start, items });
            }
            "table" => {
                let mut rows = Vec::new();
                table_rows(node, &context, &mut rows);
                let has_header = rows.first().is_some_and(|(header, _)| *header);
                let mut rows = rows.into_iter().map(|(_, cells)| cells);
                let header = if has_header { rows.next().unwrap_or_default() } else { Vec::new() };
                self.block(Block::Table { header, rows: rows.collect() });
            }
            "p" | "div" | "blockquote" | "ul" | "ol" | "li" | "details" | "summary" => {
                self.end_paragraph();
                self.children(children, context);
                self.end_paragraph();
            }
            // Tout autre élément est ignoré, pas son texte.
            _ => self.children(children, context),
        }
    }
}

/// Lignes d'un tableau : cellules, et si la ligne est un en-tête (elle contient un `<th>`).
fn table_rows(node: &NodeRef, context: &Context, rows: &mut Vec<(bool, Vec<Vec<Span>>)>) {
    for child in node.children() {
        match child.as_element().map(|element| element.name.local.as_ref()) {
            Some("thead" | "tbody" | "tfoot") => table_rows(&child, context, rows),
            Some("tr") => {
                let is = |cell: &NodeRef, names: &[&str]| {
                    cell.as_element().is_some_and(|element| names.contains(&element.name.local.as_ref()))
                };
                let header = child.children().any(|cell| is(&cell, &["th"]));
                let cells = child.children().filter(|cell| is(cell, &["th", "td"]));
                rows.push((header, cells.map(|cell| Reader::spans(cell.children(), context.clone())).collect()));
            }
            _ => {}
        }
    }
}

/// Texte d'un `<pre>`, blancs et sauts de ligne conservés.
fn raw_text(node: &NodeRef, depth: usize, out: &mut String) {
    for child in node.children() {
        if let Some(text) = child.as_text() {
            out.push_str(&text.borrow());
        } else if let Some(element) = child.as_element().filter(|_| depth < MAX_DEPTH) {
            match element.name.local.as_ref() {
                "br" => out.push('\n'),
                name if DROPPED.contains(&name) => {}
                _ => raw_text(&child, depth + 1, out),
            }
        }
    }
}

fn attribute(element: &ElementData, name: &str) -> Option<String> {
    element.attrs.borrow().iter().find(|attr| attr.name.local.as_ref() == name).map(|attr| attr.value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraph(text: &str) -> Block {
        Block::Paragraph(vec![Span::plain(text)])
    }

    #[test]
    fn scripts_styles_and_event_attributes_never_reach_the_blocks() {
        let html = "<p onclick=\"evil()\" style=\"color:red\">a<script>alert(1)</script><style>p{}</style>\
                    <img src=\"https://x.org/pixel.png\" onerror=\"evil()\" alt=\"chat\"> b</p><iframe src=\"https://x.org\">c</iframe>\
                    <svg onload=\"evil()\"><text>d</text></svg>";
        assert_eq!(html_blocks(html), [paragraph("achat b")]);
        let text = format!("{:?}", html_blocks("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(text.contains("<script>alert(1)</script>"), "un script échappé est du texte à lire : {text}");
    }

    #[test]
    fn only_http_links_keep_their_target() {
        for url in ["javascript:alert(1)", " javascript:alert(1)", "JaVaScRiPt://x.org/%0aevil()", "file:///etc/passwd", "data:text/html,x", "mailto:a@b.c", "/x"] {
            assert_eq!(html_blocks(&format!("<a href=\"{url}\">clic</a>")), [paragraph("clic")], "{url}");
        }
        assert_eq!(
            html_blocks("<a href=\"https://x.org/?a=1&amp;b=2\" onclick=\"evil()\">clic</a>"),
            [Block::Paragraph(vec![Span { link: Some("https://x.org/?a=1&b=2".into()), ..Span::plain("clic") }])]
        );
    }

    #[test]
    fn unknown_elements_keep_their_text_and_the_reply_fallback_is_dropped() {
        assert_eq!(html_blocks("<mx-reply><blockquote>cité</blockquote></mx-reply><marquee>a <font color=\"red\">b</font></marquee>"), [paragraph("a b")]);
        assert_eq!(html_blocks("<p> a\n  b </p>\n<p>c<br>d</p>"), [paragraph("a b"), paragraph("c\nd")]);
        assert_eq!(html_blocks("<!-- rien --> \n"), []);
    }

    /// Ce que l'on envoie se relit à l'identique : mêmes blocs depuis notre HTML que depuis le Markdown d'origine.
    #[test]
    fn the_html_we_send_reads_back_as_the_same_blocks() {
        let source = "# Titre *it*\n\nun **gras** `code` ~~non~~ [lien](https://x.org/a)\nsuite\n\n- a\n- b\n  1. c\n\n> cité\n>\n> - d\n\n\
                      ```rust\nfn a() {\n    \"<b>\"\n}\n```\n\n| h | i |\n|---|---|\n| **j** | k |\n\n---\n\nfin & <script>";
        let html = domain::formatted_message(source, &[]).0.expect("mis en forme");
        assert_eq!(html_blocks(&html), domain::markdown_blocks(source), "{html}");
    }

    #[test]
    fn hostile_depth_is_bounded() {
        let html = format!("{}fond{}", "<blockquote>".repeat(90), "</blockquote>".repeat(90));
        fn depth(blocks: &[Block]) -> usize {
            blocks.iter().map(|block| if let Block::Quote(inner) = block { 1 + depth(inner) } else { 0 }).max().unwrap_or(0)
        }
        let blocks = html_blocks(&html);
        assert_eq!(depth(&blocks), MAX_NESTING);
        assert!(format!("{blocks:?}").contains("fond"));
        assert_eq!(html_blocks(&format!("{}fond", "<b>".repeat(2_000))), [], "au-delà de 100 éléments ouverts, rien n'est lu");
    }

    #[test]
    fn the_html_wins_over_the_body_which_is_read_as_markdown_without_it() {
        let message = |json: serde_json::Value| serde_json::from_value::<MessageType>(json).expect("message");
        let bold = |text: &str| Block::Paragraph(vec![Span { style: Style { bold: true, ..Style::default() }, ..Span::plain(text) }]);
        let html = serde_json::json!({ "msgtype": "m.text", "body": "a", "format": "org.matrix.custom.html", "formatted_body": "<b>b</b>" });
        assert_eq!(message_format(&message(html.clone())), [bold("b")]);
        let mut other = html;
        other["format"] = "org.exemple.autre".into();
        other["body"] = "**c**".into();
        assert_eq!(message_format(&message(other)), [bold("c")], "un format inconnu est ignoré");
        assert_eq!(message_format(&message(serde_json::json!({ "msgtype": "m.notice", "body": "**d**" }))), [bold("d")]);
        assert_eq!(message_format(&message(serde_json::json!({ "msgtype": "m.text", "body": "bonjour" }))), []);
    }
}
