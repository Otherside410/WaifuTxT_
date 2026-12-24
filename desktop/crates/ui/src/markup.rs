//! Affichage des messages mis en forme : une ligne de portions stylées pour la timeline ([`inline`]), et le message entier
//! ([`render_blocks`]). Ne reçoit que les types du domaine : ni HTML, ni lien autre que http(s).

use std::ops::Range;

use domain::{highlight, is_mention_link, list_marker, Block, Span, Token};
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;

use crate::theme_gpui::Palette;

/// Tailles des titres de niveau 1 à 6, en pixels.
const HEADING_SIZES: [f32; 6] = [22.0, 19.0, 17.0, 15.0, 14.0, 13.0];
const CODE_TEXT_SIZE: f32 = 12.0;

/// Portions `spans` dans un seul texte ; un clic sur un lien l'ouvre dans le navigateur du système ; une mention
/// est mise en valeur. `id` : unique dans la fenêtre.
pub fn inline(id: impl Into<ElementId>, spans: &[Span], p: &Palette, cx: &App) -> AnyElement {
    let mut text = String::new();
    let (mut styles, mut fonts) = (Vec::new(), Vec::new());
    let (mut ranges, mut urls): (Vec<Range<usize>>, Vec<String>) = (Vec::new(), Vec::new());
    for span in spans {
        let range = text.len()..text.len() + span.text.len();
        text.push_str(&span.text);
        let line = |on: bool| on.then(|| px(1.0));
        let mention = span.link.as_deref().is_some_and(is_mention_link);
        let style = HighlightStyle {
            color: span.link.as_ref().map(|_| if mention { p.mention } else { p.link }),
            font_weight: span.style.bold.then_some(FontWeight::BOLD),
            font_style: span.style.italic.then_some(FontStyle::Italic),
            background_color: if mention { Some(p.mention_bg) } else { span.style.code.then_some(p.field) },
            underline: line(span.link.is_some() && !mention).map(|thickness| UnderlineStyle { thickness, ..Default::default() }),
            strikethrough: line(span.style.strike).map(|thickness| StrikethroughStyle { thickness, ..Default::default() }),
            ..Default::default()
        };
        if style != HighlightStyle::default() {
            styles.push((range.clone(), style));
        }
        if span.style.code {
            fonts.push((range.clone(), cx.theme().mono_font_family.clone()));
        }
        if let Some(url) = span.link.as_ref().filter(|_| !mention) {
            ranges.push(range);
            urls.push(url.clone());
        }
    }
    let styled = StyledText::new(text).with_highlights(styles).with_font_family_overrides(fonts);
    if urls.is_empty() {
        return styled.into_any_element();
    }
    InteractiveText::new(id, styled)
        .on_click(ranges, move |index, _, cx| {
            if let Some(url) = urls.get(index) {
                cx.open_url(url);
            }
        })
        .into_any_element()
}

/// Message entier. Chaque bloc porte un identifiant `block-<chemin>` (`block-2`, `block-2-0`…) et un libellé qui en dit la nature.
pub fn render_blocks(blocks: &[Block], p: &Palette, cx: &App) -> AnyElement {
    column("block", blocks, p, cx).into_any_element()
}

fn column(path: &str, blocks: &[Block], p: &Palette, cx: &App) -> Div {
    let children = blocks.iter().enumerate().map(|(n, block)| render_block(&format!("{path}-{n}"), block, p, cx));
    div().w_full().min_w_0().flex().flex_col().gap_2().children(children)
}

fn render_block(path: &str, block: &Block, p: &Palette, cx: &App) -> AnyElement {
    let frame = div().id(SharedString::from(path.to_owned())).w_full().min_w_0();
    let text = |suffix: &str, spans: &[Span]| inline(SharedString::from(format!("{path}{suffix}-text")), spans, p, cx);
    let (frame, label) = match block {
        Block::Paragraph(spans) => (frame.child(text("", spans)), "Paragraphe".to_owned()),
        Block::Heading(level, spans) => {
            let size = HEADING_SIZES[usize::from(level.clamp(&1, &6) - 1)];
            (frame.text_size(px(size)).font_weight(FontWeight::BOLD).child(text("", spans)), format!("Titre {level}"))
        }
        Block::Code { language, text } => {
            let colors = highlight(language.as_deref(), text).into_iter().map(|(range, token)| {
                (range, HighlightStyle { color: Some(token_color(token, p)), ..Default::default() })
            });
            let code = StyledText::new(text.clone()).with_highlights(colors);
            let label = match language {
                Some(language) => format!("Code {language}"),
                None => "Code".to_owned(),
            };
            let frame = frame
                .p_2()
                .rounded_md()
                .bg(p.field)
                .border_1()
                .border_color(p.border)
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(CODE_TEXT_SIZE))
                .child(code);
            (frame, label)
        }
        Block::Quote(blocks) => {
            let frame = frame.pl_3().border_l_2().border_color(p.text_secondary).text_color(p.text_secondary).italic();
            (frame.child(column(path, blocks, p, cx)), "Citation".to_owned())
        }
        Block::List { start, items } => {
            let rows = items.iter().enumerate().map(|(n, item)| {
                div()
                    .w_full()
                    .flex()
                    .gap_2()
                    .child(div().flex_none().min_w(px(16.0)).child(list_marker(*start, n)))
                    .child(column(&format!("{path}-{n}"), item, p, cx).flex_1())
            });
            (frame.pl_2().flex().flex_col().gap_1().children(rows), format!("Liste de {} éléments", items.len()))
        }
        Block::Table { header, rows } => {
            let columns = rows.iter().map(Vec::len).chain([header.len()]).max().unwrap_or(0);
            let lines = [header].into_iter().filter(|header| !header.is_empty()).chain(rows).enumerate().map(|(n, cells)| {
                let head = n == 0 && !header.is_empty();
                let cells = (0..columns).map(|c| {
                    let content = cells.get(c).map(|spans| text(&format!("-{n}-{c}"), spans));
                    let cell = div().flex_1().min_w_0().px_2().py_1().border_r_1().border_b_1().border_color(p.border).children(content);
                    if head { cell.bg(p.field).font_weight(FontWeight::BOLD) } else { cell }
                });
                div().w_full().flex().children(cells)
            });
            let frame = frame.flex().flex_col().border_t_1().border_l_1().border_color(p.border).children(lines);
            (frame, format!("Tableau de {} lignes et {columns} colonnes", rows.len()))
        }
        Block::Rule => (frame.h(px(1.0)).bg(p.border), "Séparateur".to_owned()),
    };
    frame.test_support().aria_label(SharedString::from(label)).into_any_element()
}

fn token_color(token: Token, p: &Palette) -> Hsla {
    match token {
        Token::Keyword => p.link,
        Token::String | Token::Added => p.presence_online,
        Token::Number => p.presence_away,
        Token::Name => p.info,
        Token::Comment => p.text_secondary,
        Token::Removed => p.error,
    }
}
