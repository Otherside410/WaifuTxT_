//! Sélecteur d'émojis, le même pour les réactions et le champ de message : récents, rapides, catégories et recherche, à la souris ou au
//! clavier. Il annonce le choix ; l'appelant l'ouvre, le place et le ferme.

use domain::{emojis, search_emojis, EMOJI_GROUPS, QUICK_EMOJIS};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveLeft, MoveRight, MoveUp};
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::theme_gpui::Palette;

const COLUMNS: usize = 9;
const CELL: f32 = 32.0;
const PADDING: f32 = 8.0;
const VISIBLE_ROWS: f32 = 7.0;
const META_TEXT_SIZE: f32 = 11.0;

#[derive(Debug, Clone, PartialEq)]
pub enum EmojiPickerEvent {
    Picked(String),
    /// Échap, ou clic à l'extérieur (avec sa position).
    Dismissed(Option<Point<Pixels>>),
}

/// Appelé aussitôt (et non par un événement différé) : le sélecteur est fermé dès le clic traité.
type OnEvent = Box<dyn Fn(EmojiPickerEvent, &mut Window, &mut App)>;

/// Case de la grille.
struct Cell {
    /// Identifiant d'élément : `picker-recent-0`, `picker-emoji-0` (rapides) ou `emoji-wave`.
    id: SharedString,
    text: SharedString,
    /// Pied du sélecteur : « signe de la main · :wave: ».
    caption: SharedString,
}

/// Ligne de la liste virtualisée, titre ou cases.
enum Row {
    Title(&'static str),
    Cells(std::ops::Range<usize>),
}

pub struct EmojiPicker {
    search: Entity<InputState>,
    recent: Vec<String>,
    cells: Vec<Cell>,
    rows: Vec<Row>,
    /// Ligne du titre de chaque catégorie, dans l'ordre de `EMOJI_GROUPS`. Vide pendant une recherche.
    groups: Vec<usize>,
    /// Case visée au clavier ou survolée.
    active: Option<usize>,
    scroll: UniformListScrollHandle,
    on_event: OnEvent,
}

impl EmojiPicker {
    /// `recent` : le plus récent en tête. Le champ de recherche prend le focus.
    pub fn new(
        recent: Vec<String>,
        on_event: impl Fn(EmojiPickerEvent, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Chercher un émoji"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refresh(cx);
            }
        })
        .detach();
        search.update(cx, |state, cx| state.focus(window, cx));
        let mut this = Self {
            search,
            recent,
            cells: Vec::new(),
            rows: Vec::new(),
            groups: Vec::new(),
            active: None,
            scroll: UniformListScrollHandle::new(),
            on_event: Box::new(on_event),
        };
        this.refresh(cx);
        this
    }

    /// Refait la grille selon la recherche.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.cells.clear();
        self.rows.clear();
        self.groups.clear();
        let query = self.search.read(cx).value();
        if query.trim().is_empty() {
            let caption = |text: &str| emojis().iter().find(|emoji| emoji.text == text).map(caption_of).unwrap_or_default();
            let recent = self.recent.iter().enumerate().map(|(n, text)| cell(format!("picker-recent-{n}"), text, caption(text))).collect();
            self.section("Récents", recent);
            let quick = QUICK_EMOJIS.iter().enumerate().map(|(n, text)| cell(format!("picker-emoji-{n}"), text, caption(text))).collect();
            self.section("Rapides", quick);
            for (group, title, _) in EMOJI_GROUPS {
                self.groups.push(self.rows.len());
                self.section(title, emojis().iter().filter(|emoji| emoji.group == group).map(cell_of).collect());
            }
            self.active = None;
        } else {
            self.section("Résultats", search_emojis(&query).into_iter().map(cell_of).collect());
            // Entrée choisit aussitôt le premier résultat.
            self.active = (!self.cells.is_empty()).then_some(0);
        }
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn section(&mut self, title: &'static str, cells: Vec<Cell>) {
        if cells.is_empty() {
            return;
        }
        self.rows.push(Row::Title(title));
        let (start, end) = (self.cells.len(), self.cells.len() + cells.len());
        self.cells.extend(cells);
        self.rows.extend((start..end).step_by(COLUMNS).map(|first| Row::Cells(first..(first + COLUMNS).min(end))));
    }

    fn pick(&self, index: usize, window: &mut Window, cx: &mut App) {
        if let Some(cell) = self.cells.get(index) {
            (self.on_event)(EmojiPickerEvent::Picked(cell.text.to_string()), window, cx);
        }
    }

    /// Case voisine de `from` dans la direction donnée ; au bord, la même.
    fn neighbour(&self, from: usize, step: Step) -> usize {
        let last = self.cells.len().saturating_sub(1);
        let lines: Vec<&std::ops::Range<usize>> =
            self.rows.iter().filter_map(|row| if let Row::Cells(cells) = row { Some(cells) } else { None }).collect();
        let Some(line) = lines.iter().position(|cells| cells.contains(&from)) else { return 0 };
        let vertical = |line: Option<&&std::ops::Range<usize>>, column: usize| {
            line.map_or(from, |cells| (cells.start + column).min(cells.end.saturating_sub(1)))
        };
        let column = from - lines[line].start;
        match step {
            Step::Left => from.saturating_sub(1),
            Step::Right => (from + 1).min(last),
            Step::Up => vertical(line.checked_sub(1).and_then(|line| lines.get(line)), column),
            Step::Down => vertical(lines.get(line + 1), column),
        }
    }

    fn step(&mut self, step: Step, cx: &mut Context<Self>) {
        // Les flèches pilotent la grille, pas le curseur de la recherche.
        cx.stop_propagation();
        if self.cells.is_empty() {
            return;
        }
        let active = self.active.map_or(0, |active| self.neighbour(active, step));
        self.active = Some(active);
        if let Some(row) = self.rows.iter().position(|row| matches!(row, Row::Cells(cells) if cells.contains(&active))) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn render_row(&self, row: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        match &self.rows[row] {
            Row::Title(title) => div()
                .h(px(CELL))
                .flex()
                .items_end()
                .pb_1()
                .text_size(px(META_TEXT_SIZE))
                .text_color(p.text_secondary)
                .child(*title)
                .into_any_element(),
            Row::Cells(cells) => div()
                .h(px(CELL))
                .flex()
                .children(cells.clone().map(|index| {
                    let cell = &self.cells[index];
                    let active = self.active == Some(index);
                    div()
                        .id(cell.id.clone())
                        .size(px(CELL))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .text_size(px(20.0))
                        .when(active, |this| this.bg(p.selected))
                        .on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if this.active != Some(index) {
                                this.active = Some(index);
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| this.pick(index, window, cx)))
                        .child(cell.text.clone())
                        .test_support()
                        .aria_label(cell.text.clone())
                }))
                .into_any_element(),
        }
    }
}

#[derive(Clone, Copy)]
enum Step {
    Up,
    Down,
    Left,
    Right,
}

fn cell(id: String, text: &str, caption: SharedString) -> Cell {
    Cell { id: id.into(), text: text.to_owned().into(), caption }
}

fn cell_of(emoji: &domain::Emoji) -> Cell {
    cell(format!("emoji-{}", emoji.shortcode()), emoji.text, caption_of(emoji))
}

fn caption_of(emoji: &domain::Emoji) -> SharedString {
    format!("{} · :{}:", emoji.name, emoji.shortcode()).into()
}

impl Render for EmojiPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let tabs = (!self.groups.is_empty()).then(|| {
            div().flex().justify_between().children(EMOJI_GROUPS.iter().zip(self.groups.clone()).map(|((group, title, icon), row)| {
                Button::new(SharedString::from(format!("emoji-group-{group}"))).ghost().xsmall().label(*icon).tooltip(*title).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.scroll.scroll_to_item_strict(row, ScrollStrategy::Top);
                        this.search.update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    }),
                )
            }))
        });
        let caption = match self.active.and_then(|active| self.cells.get(active)) {
            Some(cell) => cell.caption.clone(),
            None if self.cells.is_empty() => "Aucun émoji ne correspond.".into(),
            None => "Flèches et Entrée pour choisir".into(),
        };
        let list = uniform_list(
            "emoji-rows",
            self.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let end = range.end.min(this.rows.len());
                (range.start.min(end)..end).map(|row| this.render_row(row, p, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll);
        div()
            .id("emoji-picker")
            .w(px(COLUMNS as f32 * CELL + 2.0 * PADDING + 2.0))
            .p(px(PADDING))
            .flex()
            .flex_col()
            .gap_2()
            .rounded_md()
            .bg(p.panel)
            .border_1()
            .border_color(p.border)
            .shadow_md()
            .occlude()
            // Phase de capture : avant le champ de recherche, qui a le focus.
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(Step::Up, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(Step::Down, cx)))
            .capture_action(cx.listener(|this, _: &MoveLeft, _, cx| this.step(Step::Left, cx)))
            .capture_action(cx.listener(|this, _: &MoveRight, _, cx| this.step(Step::Right, cx)))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                if let Some(active) = this.active {
                    this.pick(active, window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                (this.on_event)(EmojiPickerEvent::Dismissed(None), window, cx);
            }))
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                (this.on_event)(EmojiPickerEvent::Dismissed(Some(event.position)), window, cx);
            }))
            .child(Input::new(&self.search).id("emoji-search").small().bg(p.field))
            .children(tabs)
            .child(div().h(px(VISIBLE_ROWS * CELL)).child(list.size_full()))
            .child(
                div()
                    .id("emoji-caption")
                    .truncate()
                    .text_size(px(META_TEXT_SIZE))
                    .text_color(p.text_secondary)
                    .child(caption.clone())
                    .test_support()
                    .aria_label(caption),
            )
            .test_support()
            .aria_label("Choisir un émoji")
    }
}
