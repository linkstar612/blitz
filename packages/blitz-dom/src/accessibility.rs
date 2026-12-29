use crate::{
    BaseDocument, ElementData, Node as BlitzDomNode, NodeData, NodeId as BlitzDomNodeId, local_name,
};
use accesskit::{Node as AccessKitNode, NodeId, Role, Toggled, TreeId, TreeInfo, TreeUpdate};
use icu_segmenter::{GraphemeClusterSegmenter, GraphemeClusterSegmenterBorrowed};
use style::properties::longhands::visibility;
use stylo_taffy::CopyStyleGetters;

const GRAPHEMES: GraphemeClusterSegmenterBorrowed<'static> = GraphemeClusterSegmenter::new();

/// polyvox R-ONB.1: a text run holds at most this many characters, because
/// AccessKit stores word starts as `u8` character indices.
const MAX_RUN_CHARS: usize = 255;

/// polyvox R-ONB.1: ids for the second and later runs of a long or
/// multi-line text node. Blitz node ids are slab indices, far below this, and
/// the window takes `u64::MAX`. blitz-shell ignores action requests, so no
/// id here has to map back to a DOM node.
const EXTRA_RUN_ID: u64 = 1 << 63;

/// One AccessKit text run cut from a DOM text node.
struct TextRunPiece {
    value: String,
    character_lengths: Vec<u8>,
    word_starts: Vec<u8>,
}

/// Kana and the Han blocks: scripts written without spaces between words.
fn is_han_or_kana(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3134F
    )
}

/// polyvox R-ONB.1: a DOM text node as AccessKit text runs.
///
/// accesskit_consumer (0.39) takes a run's length from `character_lengths`
/// alone, so a run without them is zero characters long: a position at its
/// start is also at its end. `Position::backward_to_paragraph_start` then
/// steps from the start of the next run back onto the same position forever,
/// inside the platform adapter's read lock on the tree, so the UI thread's
/// next tree update waits forever and the window stops answering. And
/// `backward_to_character_start` subtracts one from index 0, which panics
/// with overflow checks and leaves the run without them.
///
/// So every run carries what `Node::character_lengths` and
/// `Node::word_starts` ask for: one length per grapheme cluster in UTF-8
/// bytes, summing to the value's length (a cluster longer than 255 bytes is
/// cut at char boundaries, since the lengths are `u8`), and the start of each
/// word: a character after whitespace, and each Han or kana character, as
/// UAX #29 splits them without a dictionary. The whitespace after a word
/// belongs to it. ICU's word segmenter is not used here: without dictionary
/// data it logs a warning for every Chinese or Japanese run it meets, and
/// this runs on the UI thread at every tree rebuild.
/// A run ends after a hard line break, as AccessKit asks, and holds at most
/// [`MAX_RUN_CHARS`] characters, cut at a word start when one is in reach.
/// Each run labels its parent, and the consumer joins labels with a space,
/// so a cut adds whitespace to a name and never drops text. An empty text
/// node gives no run at all: a run of zero characters is the case above.
fn text_run_pieces(text: &str) -> Vec<TextRunPiece> {
    // Characters as (byte offset, length). ASCII needs no segmenter: every
    // byte is a character, except that CR LF is one.
    let mut chars: Vec<(usize, u8)> = Vec::new();
    if text.is_ascii() {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let len = if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            chars.push((i, len));
            i += usize::from(len);
        }
    }
    let mut prev = 0;
    let segments = (!text.is_ascii()).then(|| GRAPHEMES.segment_str(text).skip(1));
    for end in segments.into_iter().flatten() {
        let mut at = prev;
        while end - at > usize::from(u8::MAX) {
            let mut cut = at + usize::from(u8::MAX);
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            chars.push((at, (cut - at) as u8));
            at = cut;
        }
        chars.push((at, (end - at) as u8));
        prev = end;
    }
    let is_break = |i: usize| {
        let (at, len) = chars[i];
        matches!(&text[at..at + usize::from(len)], "\n" | "\r\n" | "\r")
    };

    // Word starts as character indices, sorted.
    let first_char = |i: usize| text[chars[i].0..].chars().next().unwrap_or(' ');
    let mut word_starts = vec![0usize];
    for i in 1..chars.len() {
        let (prev, cur) = (first_char(i - 1), first_char(i));
        if !cur.is_whitespace()
            && (prev.is_whitespace() || is_han_or_kana(cur) || is_han_or_kana(prev))
        {
            word_starts.push(i);
        }
    }

    let mut pieces = Vec::new();
    let mut first = 0;
    while first < chars.len() {
        let limit = (first + MAX_RUN_CHARS).min(chars.len());
        let mut last = (first..limit)
            .find(|&i| is_break(i))
            .map_or(limit, |i| i + 1);
        if last == limit && limit < chars.len() {
            if let Some(&w) = word_starts.iter().rev().find(|&&w| w > first && w <= limit) {
                last = w;
            }
        }
        let byte_end = chars.get(last).map_or(text.len(), |c| c.0);
        let starts_paragraph = first == 0 || is_break(first - 1);
        let mut run_word_starts: Vec<u8> = word_starts
            .iter()
            .filter(|&&w| w >= first && w < last)
            .map(|&w| (w - first) as u8)
            .collect();
        if starts_paragraph && run_word_starts.first() != Some(&0) {
            run_word_starts.insert(0, 0);
        }
        pieces.push(TextRunPiece {
            value: text[chars[first].0..byte_end].to_owned(),
            character_lengths: chars[first..last].iter().map(|c| c.1).collect(),
            word_starts: run_word_starts,
        });
        first = last;
    }
    pieces
}

impl BaseDocument {
    pub fn build_accessibility_tree(&self) -> TreeUpdate {
        let mut nodes = std::collections::HashMap::new();
        let mut window = AccessKitNode::new(Role::Window);
        let mut hidden_nodes = std::collections::HashSet::new();
        let mut extra_runs = Vec::new();
        let mut labelled_by_nodes = Vec::new();
        let mut described_by_nodes = Vec::new();

        self.visit(|node_id, node| {
            if node.is_hidden_from_accessibility_tree()
                || node
                    .parent
                    .map(|p| hidden_nodes.contains(&p))
                    .unwrap_or(false)
            {
                hidden_nodes.insert(node_id);
                return;
            }
            let parent = node
                .parent
                .and_then(|parent_id| nodes.get_mut(&parent_id))
                .map(|(_, parent)| parent)
                .unwrap_or(&mut window);
            if node.is_text_node() {
                // polyvox R-ONB.1: see `text_run_pieces`.
                let text = node.text_content();
                let mut runs = Vec::new();
                for (i, piece) in text_run_pieces(&text).into_iter().enumerate() {
                    let id = if i == 0 {
                        NodeId(node.id.as_u64())
                    } else {
                        NodeId(EXTRA_RUN_ID | (node.id.as_u64() << 20) | i as u64)
                    };
                    let mut run = AccessKitNode::new(Role::TextRun);
                    run.set_value(piece.value);
                    run.set_character_lengths(piece.character_lengths);
                    run.set_word_starts(piece.word_starts);
                    parent.push_child(id);
                    parent.push_labelled_by(id);
                    runs.push((id, run));
                }
                let mut runs = runs.into_iter();
                if let Some(first) = runs.next() {
                    nodes.insert(node_id, first);
                }
                extra_runs.extend(runs);
                return;
            }
            let (id, builder) = self.build_accessibility_node(node, parent);

            if node.attr(local_name!("aria-labelledby")).is_some() {
                labelled_by_nodes.push(node_id);
            }
            if node.attr(local_name!("aria-describedby")).is_some() {
                described_by_nodes.push(node_id);
            }
            nodes.insert(node_id, (id, builder));
        });

        let mut label = FlatText::default();
        for node_id in labelled_by_nodes {
            let Some(id_refs) = self.nodes[node_id].attr(local_name!("aria-labelledby")) else {
                continue;
            };
            let Some((id, mut builder)) = nodes.remove(&node_id) else {
                continue;
            };
            let mut has_target = false;
            label.clear();
            for target in self.referenced_dom_ids_to_node_ids(id_refs) {
                if !has_target {
                    builder.clear_labelled_by();
                    has_target = true;
                }
                if target == node_id || nodes.contains_key(&target) {
                    builder.push_labelled_by(NodeId(target.as_u64()));
                }
                self.nodes[target].write_text_alternative(&mut label);
                label.break_word();
            }
            if !label.text.is_empty() {
                builder.set_label(label.text.as_str());
            }
            nodes.insert(node_id, (id, builder));
        }

        for node_id in described_by_nodes {
            let Some(id_refs) = self.nodes[node_id].attr(local_name!("aria-describedby")) else {
                continue;
            };
            let Some((id, mut builder)) = nodes.remove(&node_id) else {
                continue;
            };
            for target in self.referenced_dom_ids_to_node_ids(id_refs) {
                if target == node_id || nodes.contains_key(&target) {
                    builder.push_described_by(NodeId(target.as_u64()));
                }
            }
            nodes.insert(node_id, (id, builder));
        }

        // polyvox R-PSJ.1: the focused element can stand in a part that is hidden now (a settings page kept warm
        // behind the open one) and so in no node of this tree. accesskit_consumer panics on a focus that is not
        // in the tree, and the window with it. The nearest element around it that is there takes its place, or
        // else the window.
        let focus = std::iter::successors(self.focus_node_id, |&id| self.nodes.get(id)?.parent)
            .find_map(|id| nodes.get(&id).map(|(ak, _)| *ak))
            .unwrap_or(NodeId(u64::MAX));

        let mut nodes: Vec<_> = nodes
            .into_iter()
            .map(|(_, (id, node))| (id, node))
            .collect();
        nodes.extend(extra_runs);
        nodes.push((NodeId(u64::MAX), window));

        let tree = TreeInfo::new(NodeId(u64::MAX));
        TreeUpdate {
            tree_id: TreeId::ROOT,
            nodes,
            tree: Some(tree),
            focus,
        }
    }

    fn referenced_dom_ids_to_node_ids<'a>(
        &'a self,
        nodes_reference: &'a str,
    ) -> impl Iterator<Item = BlitzDomNodeId> + 'a {
        nodes_reference
            .split_ascii_whitespace()
            .filter_map(|dom_id| self.nodes_to_id.get(dom_id)?.first().copied())
    }

    fn build_accessibility_node(
        &self,
        node: &BlitzDomNode,
        parent: &mut AccessKitNode,
    ) -> (NodeId, AccessKitNode) {
        let id = NodeId(node.id.as_u64());

        let mut builder = AccessKitNode::default();
        if node.parent.is_none() {
            builder.set_role(Role::Window)
        } else if let Some(element_data) = node.element_data() {
            let name = element_data.name.local.to_string();
            let role_attr = element_data.attr(local_name!("role"));

            // TODO: The roles of elements with strong native semantics cannot be overridden; see
            // https://www.w3.org/TR/wai-aria-1.2/#host_general_conflict.
            let role = role_attr
                .and_then(role_from_name)
                .or_else(|| role_from_element_data(element_data))
                .unwrap_or(Role::Unknown);

            builder.set_role(role);

            // https://www.w3.org/TR/wai-aria-1.2/#tree_exclusion
            if element_data.attr(local_name!("aria-hidden")) == Some("true") {
                builder.set_hidden();
            }

            if let Some(aria_expanded) = element_data.attr(local_name!("aria-expanded"))
                && let Ok(aria_expanded) = aria_expanded.parse()
            {
                builder.set_expanded(aria_expanded);
            }

            if element_data.attr(local_name!("aria-disabled")) == Some("true") {
                builder.set_disabled();
            }

            if let Some(aria_selected) = element_data.attr(local_name!("aria-selected"))
                && let Ok(aria_selected) = aria_selected.parse()
            {
                builder.set_selected(aria_selected);
            }

            if let Some(aria_label) = element_data.attr(local_name!("aria-label")) {
                builder.set_label(aria_label);
            }
            if let Some(aria_description) = element_data.attr(local_name!("aria-description")) {
                builder.set_description(aria_description);
            }
            if let Some(aria_level) = element_data.attr(local_name!("aria-level"))
                && let Ok(aria_level) = aria_level.parse::<usize>()
                // Accesskit levels are 0-based, while ARIA levels are 1-based
                // See https://docs.rs/accesskit/latest/accesskit/struct.Node.html#method.level
                && let Some(aria_level) = aria_level.checked_sub(1)
            {
                builder.set_level(aria_level);
            } else if let Some(default_level) = default_level_for_tag(&name) {
                builder.set_level(default_level);
            } else if let Some(default_level) = default_level_for_role(role) {
                builder.set_level(default_level);
            }

            set_native_name_and_states(&mut builder, element_data);

            builder.set_html_tag(name);
        }

        parent.push_child(id);

        (id, builder)
    }
}

impl BlitzDomNode {
    // https://www.w3.org/TR/wai-aria-1.2/#tree_exclusion
    fn is_hidden_from_accessibility_tree(&self) -> bool {
        self.try_stylo_element_data()
            .as_ref()
            .and_then(|s| s.get())
            .and_then(|s| {
                let style = s.styles.get_primary()?;
                Some(
                    style.get_box().get_display().is_none()
                        || style.clone_visibility() != visibility::computed_value::T::Visible,
                )
            })
            .unwrap_or(false)
    }

    fn write_text_alternative(&self, out: &mut FlatText) {
        match self
            .attr(local_name!("aria-label"))
            .filter(|aria_label| !aria_label.trim_ascii().is_empty())
        {
            Some(aria_label) => out.push(aria_label),
            None => self.write_flat_text_content(out),
        }
    }

    fn write_flat_text_content(&self, out: &mut FlatText) {
        match &self.data {
            NodeData::Text(data) => out.push(&data.content),
            NodeData::Element(..) | NodeData::AnonymousBlock(..) => {
                for &child_id in &self.children {
                    self.with(child_id).write_flat_text_content(out);
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct FlatText {
    text: String,
    pending_space: bool,
}

impl FlatText {
    fn push(&mut self, text: &str) {
        for (i, word) in text.split(|c: char| c.is_ascii_whitespace()).enumerate() {
            self.pending_space |= i > 0;
            if word.is_empty() {
                continue;
            }
            if self.pending_space && !self.text.is_empty() {
                self.text.push(' ');
            }
            self.pending_space = false;
            self.text.push_str(word);
        }
    }

    fn break_word(&mut self) {
        self.pending_space = true;
    }

    fn clear(&mut self) {
        self.text.clear();
        self.pending_space = false;
    }
}

/// polyvox R-OMS.40: the name and states upstream's ARIA pass leaves out:
/// the `title` fallback name, the checked and pressed states, the native
/// `disabled` attribute and the range and text values, from ARIA first and
/// the native control second, so a screen reader can name a kit control (a
/// `div` with `role`) and read its state.
/// <https://www.w3.org/TR/html-aam-1.0/>
fn set_native_name_and_states(builder: &mut AccessKitNode, el: &ElementData) {
    let attr = |name| el.attr(name).map(str::trim).filter(|v| !v.is_empty());

    // Name: a blank `aria-label` is ignored, then `title` (accname step 2I,
    // the tooltip). A non-blank `aria-label` was set by the caller.
    if attr(local_name!("aria-label")).is_none()
        && let Some(title) = attr(local_name!("title"))
    {
        builder.set_label(title);
    }

    let tristate = |value: &str| match value {
        "true" => Some(Toggled::True),
        "false" => Some(Toggled::False),
        "mixed" => Some(Toggled::Mixed),
        _ => None,
    };
    let toggled = attr(local_name!("aria-checked"))
        .and_then(tristate)
        .or_else(|| attr(local_name!("aria-pressed")).and_then(tristate))
        .or_else(|| el.checkbox_input_checked().map(Toggled::from));
    if let Some(toggled) = toggled {
        builder.set_toggled(toggled);
    }

    if el.has_attr(local_name!("disabled")) {
        builder.set_disabled();
    }

    let number = |name| attr(name).and_then(|v| v.parse::<f64>().ok());
    let is_range =
        el.name.local == local_name!("input") && el.attr(local_name!("type")) == Some("range");
    let now = number(local_name!("aria-valuenow"))
        .or_else(|| is_range.then(|| number(local_name!("value"))).flatten());
    if let Some(now) = now {
        builder.set_numeric_value(now);
    }
    let min = number(local_name!("aria-valuemin")).or_else(|| {
        is_range
            .then(|| number(local_name!("min")).or(Some(0.0)))
            .flatten()
    });
    if let Some(min) = min {
        builder.set_min_numeric_value(min);
    }
    let max = number(local_name!("aria-valuemax")).or_else(|| {
        is_range
            .then(|| number(local_name!("max")).or(Some(100.0)))
            .flatten()
    });
    if let Some(max) = max {
        builder.set_max_numeric_value(max);
    }

    // Text value: `aria-valuetext`, else a text field's current text. A
    // password field never exposes its text.
    if let Some(text) = attr(local_name!("aria-valuetext")) {
        builder.set_value(text);
    } else if let Some(input) = el.text_input_data()
        && el.attr(local_name!("type")) != Some("password")
    {
        builder.set_value(input.editor.raw_text());
    }
}

fn role_from_name(name: &str) -> Option<Role> {
    match name {
        "alert" => Some(Role::Alert),
        "alertdialog" => Some(Role::AlertDialog),
        "button" => Some(Role::Button),
        "checkbox" => Some(Role::CheckBox),
        "dialog" => Some(Role::Dialog),
        "gridcell" => Some(Role::GridCell),
        "link" => Some(Role::Link),
        "log" => Some(Role::Log),
        "marquee" => Some(Role::Marquee),
        "menuitem" => Some(Role::MenuItem),
        "menuitemcheckbox" => Some(Role::MenuItemCheckBox),
        "menuitemradio" => Some(Role::MenuItemRadio),
        "option" => Some(Role::ListBoxOption),
        "progressbar" => Some(Role::ProgressIndicator),
        "radio" => Some(Role::RadioButton),
        "scrollbar" => Some(Role::ScrollBar),
        "slider" => Some(Role::Slider),
        "spinbutton" => Some(Role::SpinButton),
        "status" => Some(Role::Status),
        "tab" => Some(Role::Tab),
        "tabpanel" => Some(Role::TabPanel),
        "textbox" => Some(Role::TextInput),
        "timer" => Some(Role::Timer),
        "tooltip" => Some(Role::Tooltip),
        "treeitem" => Some(Role::TreeItem),
        "combobox" => Some(Role::ComboBox),
        "grid" => Some(Role::Grid),
        "listbox" => Some(Role::ListBox),
        "menu" => Some(Role::Menu),
        "menubar" => Some(Role::MenuBar),
        "radiogroup" => Some(Role::RadioGroup),
        "tablist" => Some(Role::TabList),
        "tree" => Some(Role::Tree),
        "treegrid" => Some(Role::TreeGrid),
        "article" => Some(Role::Article),
        "columnheader" => Some(Role::ColumnHeader),
        "definition" => Some(Role::Definition),
        "document" => Some(Role::Document),
        "group" => Some(Role::Group),
        "heading" => Some(Role::Heading),
        "img" => Some(Role::Image),
        "list" => Some(Role::List),
        "listitem" => Some(Role::ListItem),
        "math" => Some(Role::Math),
        "note" => Some(Role::Note),
        "region" => Some(Role::Region),
        "row" => Some(Role::Row),
        "rowgroup" => Some(Role::RowGroup),
        "rowheader" => Some(Role::RowHeader),
        "toolbar" => Some(Role::Toolbar),
        "application" => Some(Role::Application),
        "banner" => Some(Role::Banner),
        "complementary" => Some(Role::Complementary),
        "contentinfo" => Some(Role::ContentInfo),
        "form" => Some(Role::Form),
        "main" => Some(Role::Main),
        "navigation" => Some(Role::Navigation),
        "search" => Some(Role::Search),
        _ => None,
    }
}

fn default_level_for_tag(name: &str) -> Option<usize> {
    // Accesskit levels are 0-based, while ARIA levels are 1-based
    // See https://docs.rs/accesskit/latest/accesskit/struct.Node.html#method.level
    match name {
        "h1" => Some(0),
        "h2" => Some(1),
        "h3" => Some(2),
        "h4" => Some(3),
        "h5" => Some(4),
        "h6" => Some(5),
        _ => None,
    }
}

fn default_level_for_role(role: Role) -> Option<usize> {
    match role {
        // ARIA specifies an implicit level of 2 for the heading role. Accesskit levels are 0-based,
        // so this turns into level 1
        Role::Heading => Some(1),
        _ => None,
    }
}

fn role_from_element_data(element_data: &ElementData) -> Option<Role> {
    // <https://www.w3.org/TR/html-aam-1.0/>
    match &*element_data.name.local {
        // Document structure
        "article" => Some(Role::Article),
        "aside" => Some(Role::Complementary),
        "footer" => Some(Role::Footer),
        "header" => Some(Role::Header),
        "main" => Some(Role::Main),
        "nav" => Some(Role::Navigation),
        "search" => Some(Role::Search),
        "section" => Some(Role::Section),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(Role::Heading),
        "p" => Some(Role::Paragraph),
        "blockquote" => Some(Role::Blockquote),
        "figure" => Some(Role::Figure),
        "figcaption" | "caption" => Some(Role::Caption),
        "hr" => Some(Role::Splitter),

        // Grouping
        "ul" | "ol" | "menu" => Some(Role::List),
        "li" => Some(Role::ListItem),
        "dl" => Some(Role::DescriptionList),
        "dt" => Some(Role::Term),
        "dd" => Some(Role::Definition),
        "dialog" => Some(Role::Dialog),
        "fieldset" => Some(Role::Group),
        "form" => Some(Role::Form),
        "div" => Some(Role::GenericContainer),

        // Tables
        "table" => Some(Role::Table),
        "thead" | "tbody" | "tfoot" => Some(Role::RowGroup),
        "tr" => Some(Role::Row),
        "td" => Some(Role::Cell),
        "th" => match element_data.attr(local_name!("scope")) {
            Some("row") | Some("rowgroup") => Some(Role::RowHeader),
            _ => Some(Role::ColumnHeader),
        },

        // Interactive
        // An <a> is only a link when it has an href.
        "a" => match element_data.attr(local_name!("href")) {
            Some(_) => Some(Role::Link),
            None => Some(Role::GenericContainer),
        },
        "button" => Some(Role::Button),
        "label" => Some(Role::Label),
        "legend" => Some(Role::Label),
        "select" => match element_data.attr(local_name!("multiple")) {
            Some(_) => Some(Role::ListBox),
            None => Some(Role::ComboBox),
        },
        "option" => Some(Role::ListBoxOption),
        "textarea" => Some(Role::MultilineTextInput),
        "progress" => Some(Role::ProgressIndicator),
        "meter" => Some(Role::Meter),
        "output" => Some(Role::Status),
        "summary" => Some(Role::DisclosureTriangle),

        // Inline semantics
        "code" => Some(Role::Code),
        "em" => Some(Role::Emphasis),
        "strong" => Some(Role::Strong),
        "mark" => Some(Role::Mark),
        "time" => Some(Role::Time),
        // An empty `alt` marks an image as decorative: it's presentational,
        // as `role="none"` is (https://www.w3.org/TR/html-aam-1.0/#el-img-empty-alt).
        "img" => match element_data.attr(local_name!("alt")) {
            Some("") => Some(Role::GenericContainer),
            _ => Some(Role::Image),
        },
        "iframe" => Some(Role::Iframe),

        "input" => {
            let ty = element_data.attr(local_name!("type")).unwrap_or("text");
            match ty {
                "button" | "submit" | "reset" => Some(Role::Button),
                "checkbox" => Some(Role::CheckBox),
                "color" => Some(Role::ColorWell),
                "date" => Some(Role::DateInput),
                "datetime-local" => Some(Role::DateTimeInput),
                "email" => Some(Role::EmailInput),
                "number" => Some(Role::NumberInput),
                "password" => Some(Role::PasswordInput),
                "radio" => Some(Role::RadioButton),
                "range" => Some(Role::Slider),
                "search" => Some(Role::SearchInput),
                "tel" => Some(Role::PhoneNumberInput),
                "time" => Some(Role::TimeInput),
                _ => Some(Role::TextInput),
            }
        }
        _ => None,
    }
}
