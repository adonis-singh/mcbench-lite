// Copyright 2022 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

use accesskit::{
    Color, Node as NodeData, Point, Rect, Role, TextAlign, TextDecoration, TextDirection,
    TextPosition as WeakPosition, TextSelection, VerticalOffset,
};
use alloc::{string::String, vec::Vec};
use core::{cmp::Ordering, fmt};

use crate::{FilterResult, Node, TreeState, node::NodeId};

#[derive(Clone, Copy, Debug)]
pub(crate) struct InnerPosition<'a> {
    pub(crate) node: Node<'a>,
    pub(crate) character_index: usize,
}

impl<'a> InnerPosition<'a> {
    fn upgrade(tree_state: &'a TreeState, weak: WeakPosition, node_id: NodeId) -> Option<Self> {
        let node = tree_state.node_by_id(node_id.with_same_tree(weak.node))?;
        if node.role() != Role::TextRun {
            return None;
        }
        let character_index = weak.character_index;
        if character_index > node.data().character_lengths().len() {
            return None;
        }
        Some(Self {
            node,
            character_index,
        })
    }

    fn clamped_upgrade(
        tree_state: &'a TreeState,
        weak: WeakPosition,
        node_id: NodeId,
    ) -> Option<Self> {
        let node = tree_state.node_by_id(node_id.with_same_tree(weak.node))?;
        if node.role() != Role::TextRun {
            return None;
        }
        let character_index = weak
            .character_index
            .min(node.data().character_lengths().len());
        Some(Self {
            node,
            character_index,
        })
    }

    fn is_run_start(&self) -> bool {
        self.character_index == 0
    }

    fn is_line_start(&self) -> bool {
        self.is_run_start() && self.node.data().previous_on_line().is_none()
    }

    fn is_run_end(&self) -> bool {
        self.character_index == self.node.data().character_lengths().len()
    }

    fn is_line_end(&self) -> bool {
        self.is_run_end() && self.node.data().next_on_line().is_none()
    }

    fn is_paragraph_end(&self) -> bool {
        self.is_line_end() && self.node.data().value().unwrap().ends_with('\n')
    }

    fn is_document_start(&self, root_node: &Node) -> bool {
        self.is_run_start() && self.node.preceding_text_runs(root_node).next().is_none()
    }

    fn is_document_end(&self, root_node: &Node) -> bool {
        self.is_run_end() && self.node.following_text_runs(root_node).next().is_none()
    }

    fn biased_to_start(&self, root_node: &Node) -> Self {
        if self.is_run_end() {
            if let Some(node) = self.node.following_text_runs(root_node).next() {
                return Self {
                    node,
                    character_index: 0,
                };
            }
        }
        *self
    }

    fn biased_to_end(&self, root_node: &Node) -> Self {
        if self.is_run_start() {
            if let Some(node) = self.node.preceding_text_runs(root_node).next() {
                return Self {
                    node,
                    character_index: node.data().character_lengths().len(),
                };
            }
        }
        *self
    }

    fn comparable(&self, root_node: &Node) -> (Vec<usize>, usize) {
        let normalized = self.biased_to_start(root_node);
        (
            normalized.node.relative_index_path(root_node.id()),
            normalized.character_index,
        )
    }

    fn line_start(&self) -> Self {
        let mut node = self.node;
        while let Some(id) = node.data().previous_on_line() {
            node = node
                .tree_state
                .node_by_id(node.id.with_same_tree(id))
                .unwrap();
        }
        Self {
            node,
            character_index: 0,
        }
    }

    fn line_end(&self) -> Self {
        let mut node = self.node;
        while let Some(id) = node.data().next_on_line() {
            node = node
                .tree_state
                .node_by_id(node.id.with_same_tree(id))
                .unwrap();
        }
        Self {
            node,
            character_index: node.data().character_lengths().len(),
        }
    }

    pub(crate) fn downgrade(&self) -> WeakPosition {
        let (local_node_id, _) = self.node.id.to_components();
        WeakPosition {
            node: local_node_id,
            character_index: self.character_index,
        }
    }
}

impl PartialEq for InnerPosition<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.node.id() == other.node.id() && self.character_index == other.character_index
    }
}

impl Eq for InnerPosition<'_> {}

#[derive(Clone, Copy, Debug)]
pub struct Position<'a> {
    root_node: Node<'a>,
    pub(crate) inner: InnerPosition<'a>,
}

impl<'a> Position<'a> {
    pub fn to_raw(self) -> WeakPosition {
        self.inner.downgrade()
    }

    pub fn inner_node(&self) -> &Node<'a> {
        &self.inner.node
    }

    pub fn is_format_start(&self) -> bool {
        self.is_document_start()
            || (self.inner.character_index == 0
                && self.inner.node.text_attributes_differ(
                    &self
                        .inner
                        .node
                        .preceding_text_runs(&self.root_node)
                        .next()
                        .unwrap(),
                ))
    }

    pub fn is_word_start(&self) -> bool {
        self.is_paragraph_start()
            || self
                .inner
                .node
                .data()
                .word_starts()
                .binary_search(&(self.inner.character_index as u8))
                .is_ok()
    }

    pub fn is_line_start(&self) -> bool {
        self.inner.is_line_start()
    }

    pub fn is_line_end(&self) -> bool {
        self.inner.is_line_end()
    }

    pub fn is_paragraph_start(&self) -> bool {
        self.is_document_start()
            || (self.is_line_start()
                && self.inner.biased_to_end(&self.root_node).is_paragraph_end())
    }

    pub fn is_paragraph_end(&self) -> bool {
        self.is_document_end() || self.inner.is_paragraph_end()
    }

    pub fn is_paragraph_separator(&self) -> bool {
        if self.is_document_end() {
            return false;
        }
        let next = self.forward_to_character_end();
        !next.is_document_end() && next.is_paragraph_end()
    }

    pub fn is_page_start(&self) -> bool {
        self.is_document_start()
    }

    pub fn is_document_start(&self) -> bool {
        self.inner.is_document_start(&self.root_node)
    }

    pub fn is_document_end(&self) -> bool {
        self.inner.is_document_end(&self.root_node)
    }

    pub fn to_degenerate_range(&self) -> Range<'a> {
        Range::new(self.root_node, self.inner, self.inner)
    }

    pub fn to_global_usv_index(&self) -> usize {
        let mut total_length = 0usize;
        for node in self.root_node.text_runs() {
            let node_text = node.data().value().unwrap();
            if node.id() == self.inner.node.id() {
                let character_lengths = node.data().character_lengths();
                let slice_end = character_lengths[..self.inner.character_index]
                    .iter()
                    .copied()
                    .map(usize::from)
                    .sum::<usize>();
                return total_length + node_text[..slice_end].chars().count();
            }
            total_length += node_text.chars().count();
        }
        panic!("invalid position")
    }

    pub fn to_global_utf16_index(&self) -> usize {
        let mut total_length = 0usize;
        for node in self.root_node.text_runs() {
            let node_text = node.data().value().unwrap();
            if node.id() == self.inner.node.id() {
                let character_lengths = node.data().character_lengths();
                let slice_end = character_lengths[..self.inner.character_index]
                    .iter()
                    .copied()
                    .map(usize::from)
                    .sum::<usize>();
                return total_length
                    + node_text[..slice_end]
                        .chars()
                        .map(char::len_utf16)
                        .sum::<usize>();
            }
            total_length += node_text.chars().map(char::len_utf16).sum::<usize>();
        }
        panic!("invalid position")
    }

    pub fn to_line_index(&self) -> usize {
        let mut pos = *self;
        if !pos.is_line_start() {
            pos = pos.backward_to_line_start();
        }
        let mut lines_before_current = 0usize;
        while !pos.is_document_start() {
            pos = pos.backward_to_line_start();
            lines_before_current += 1;
        }
        lines_before_current
    }

    pub fn biased_to_start(&self) -> Self {
        Self {
            root_node: self.root_node,
            inner: self.inner.biased_to_start(&self.root_node),
        }
    }

    pub fn biased_to_end(&self) -> Self {
        Self {
            root_node: self.root_node,
            inner: self.inner.biased_to_end(&self.root_node),
        }
    }

    pub fn forward_to_character_start(&self) -> Self {
        let pos = self.inner.biased_to_start(&self.root_node);
        Self {
            root_node: self.root_node,
            inner: InnerPosition {
                node: pos.node,
                character_index: pos.character_index + 1,
            }
            .biased_to_start(&self.root_node),
        }
    }

    pub fn forward_to_character_end(&self) -> Self {
        let pos = self.inner.biased_to_start(&self.root_node);
        Self {
            root_node: self.root_node,
            inner: InnerPosition {
                node: pos.node,
                character_index: pos.character_index + 1,
            },
        }
    }

    pub fn backward_to_character_start(&self) -> Self {
        let pos = self.inner.biased_to_end(&self.root_node);
        Self {
            root_node: self.root_node,
            inner: InnerPosition {
                node: pos.node,
                character_index: pos.character_index - 1,
            }
            .biased_to_start(&self.root_node),
        }
    }

    pub fn forward_to_format_start(&self) -> Self {
        for node in self.inner.node.following_text_runs(&self.root_node) {
            if self.inner.node.text_attributes_differ(&node) {
                return Self {
                    root_node: self.root_node,
                    inner: InnerPosition {
                        node,
                        character_index: 0,
                    },
                };
            }
        }
        self.document_end()
    }

    pub fn forward_to_format_end(&self) -> Self {
        self.forward_to_format_start().biased_to_end()
    }

    pub fn backward_to_format_start(&self) -> Self {
        if self.inner.character_index != 0 {
            let test_pos = Self {
                root_node: self.root_node,
                inner: InnerPosition {
                    node: self.inner.node,
                    character_index: 0,
                },
            };
            if test_pos.is_format_start() {
                return test_pos;
            }
        }
        for node in self.inner.node.preceding_text_runs(&self.root_node) {
            let test_pos = Self {
                root_node: self.root_node,
                inner: InnerPosition {
                    node,
                    character_index: 0,
                },
            };
            if test_pos.is_format_start() {
                return test_pos;
            }
        }
        self.document_start()
    }

    pub fn forward_to_word_start(&self) -> Self {
        let pos = self.inner.biased_to_start(&self.root_node);
        // Wrap the following in a scope to make sure we can't misuse the
        // `word_starts` local later.
        {
            let word_starts = pos.node.data().word_starts();
            let index = match word_starts.binary_search(&(pos.character_index as u8)) {
                Ok(index) => index + 1,
                Err(index) => index,
            };
            if let Some(start) = word_starts.get(index) {
                return Self {
                    root_node: self.root_node,
                    inner: InnerPosition {
                        node: pos.node,
                        character_index: *start as usize,
                    },
                };
            }
        }
        for node in pos.node.following_text_runs(&self.root_node) {
            let start_pos = Self {
                root_node: self.root_node,
                inner: InnerPosition {
                    node,
                    character_index: 0,
                },
            };
            if start_pos.is_paragraph_start() {
                return start_pos;
            }
            if let Some(start) = node.data().word_starts().first() {
                return Self {
                    root_node: self.root_node,
                    inner: InnerPosition {
                        node,
                        character_index: *start as usize,
                    },
                };
            }
        }
        self.document_end()
    }

    pub fn forward_to_word_end(&self) -> Self {
        self.forward_to_word_start().biased_to_end()
    }

    pub fn backward_to_word_start(&self) -> Self {
        // Wrap the following in a scope to make sure we can't misuse the
        // `word_starts` local later.
        {
            let word_starts = self.inner.node.data().word_starts();
            let index = match word_starts.binary_search(&(self.inner.character_index as u8)) {
                Ok(index) => index,
                Err(index) => index,
            };
            if let Some(index) = index.checked_sub(1) {
                return Self {
                    root_node: self.root_node,
                    inner: InnerPosition {
                        node: self.inner.node,
                        character_index: word_starts[index] as usize,
                    },
                };
            }
        }
        if self.inner.character_index != 0 {
            let start_pos = Self {
                root_node: self.root_node,
                inner: InnerPosition {
                    node: self.inner.node,
                    character_index: 0,
                },
            };
            if start_pos.is_paragraph_start() {
                return start_pos;
            }
        }
        for node in self.inner.node.preceding_text_runs(&self.root_node) {
            if let Some(start) = node.data().word_starts().last() {
                return Self {
                    root_node: self.root_node,
                    inner: InnerPosition {
                        node,
                        character_index: *start as usize,
                    },
                };
            }
            let start_pos = Self {
                root_node: self.root_node,
                inner: InnerPosition {
                    node,
                    character_index: 0,
                },
            };
            if start_pos.is_paragraph_start() {
                return start_pos;
            }
        }
        self.document_start()
    }

    pub fn forward_to_line_start(&self) -> Self {
        Self {
            root_node: self.root_node,
            inner: self.inner.line_end().biased_to_start(&self.root_node),
        }
    }

    pub fn forward_to_line_end(&self) -> Self {
        let pos = self.inner.biased_to_start(&self.root_node);
        Self {
            root_node: self.root_node,
            inner: pos.line_end(),
        }
    }

    pub fn backward_to_line_start(&self) -> Self {
        let pos = self.inner.biased_to_end(&self.root_node);
        Self {
            root_node: self.root_node,
            inner: pos.line_start().biased_to_start(&self.root_node),
        }
    }

    pub fn forward_to_paragraph_start(&self) -> Self {
        let mut current = *self;
        loop {
            current = current.forward_to_line_start();
            if current.is_document_end()
                || current
                    .inner
                    .biased_to_end(&self.root_node)
                    .is_paragraph_end()
            {
                break;
            }
        }
        current
    }

    pub fn forward_to_paragraph_end(&self) -> Self {
        let mut current = *self;
        loop {
            current = current.forward_to_line_end();
            if current.is_document_end() || current.inner.is_paragraph_end() {
                break;
            }
        }
        current
    }

    pub fn backward_to_paragraph_start(&self) -> Self {
        let mut current = *self;
        loop {
            current = current.backward_to_line_start();
            if current.is_paragraph_start() {
                break;
            }
        }
        current
    }

    pub fn forward_to_page_start(&self) -> Self {
        self.document_end()
    }

    pub fn forward_to_page_end(&self) -> Self {
        self.document_end()
    }

    pub fn backward_to_page_start(&self) -> Self {
        self.document_start()
    }

    pub fn document_end(&self) -> Self {
        self.root_node.document_end()
    }

    pub fn document_start(&self) -> Self {
        self.root_node.document_start()
    }
}

impl PartialEq for Position<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.root_node.id() == other.root_node.id() && self.inner == other.inner
    }
}

impl Eq for Position<'_> {}

impl PartialOrd for Position<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        if self.root_node.id() != other.root_node.id() {
            return None;
        }
        let self_comparable = self.inner.comparable(&self.root_node);
        let other_comparable = other.inner.comparable(&self.root_node);
        Some(self_comparable.cmp(&other_comparable))
    }
}

#[derive(Debug, PartialEq)]
pub enum RangePropertyValue<T: alloc::fmt::Debug + PartialEq> {
    Single(T),
    Mixed,
}

impl<T: alloc::fmt::Debug + PartialEq> RangePropertyValue<Option<T>> {
    pub fn map<U: alloc::fmt::Debug + PartialEq>(
        self,
        f: impl FnOnce(T) -> U,
    ) -> RangePropertyValue<Option<U>> {
        match self {
            Self::Single(value) => RangePropertyValue::Single(value.map(f)),
            Self::Mixed => RangePropertyValue::Mixed,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Range<'a> {
    pub(crate) node: Node<'a>,
    pub(crate) start: InnerPosition<'a>,
    pub(crate) end: InnerPosition<'a>,
}

impl<'a> Range<'a> {
    fn new(node: Node<'a>, mut start: InnerPosition<'a>, mut end: InnerPosition<'a>) -> Self {
        if start.comparable(&node) > end.comparable(&node) {
            core::mem::swap(&mut start, &mut end);
        }
        Self { node, start, end }
    }

    pub fn node(&self) -> &Node<'a> {
        &self.node
    }

    pub fn start(&self) -> Position<'a> {
        Position {
            root_node: self.node,
            inner: self.start,
        }
    }

    pub fn end(&self) -> Position<'a> {
        Position {
            root_node: self.node,
            inner: self.end,
        }
    }

    pub fn is_degenerate(&self) -> bool {
        self.start.comparable(&self.node) == self.end.comparable(&self.node)
    }

    fn walk<F, T>(&self, mut f: F) -> Option<T>
    where
        F: FnMut(&Node<'a>) -> Option<T>,
    {
        // If the range is degenerate, we don't want to normalize it.
        // This is important e.g. when getting the bounding rectangle
        // of the caret range when the caret is at the end of a wrapped line.
        let (start, end) = if self.is_degenerate() {
            (self.start, self.start)
        } else {
            let start = self.start.biased_to_start(&self.node);
            let end = self.end.biased_to_end(&self.node);
            (start, end)
        };
        if let Some(result) = f(&start.node) {
            return Some(result);
        }
        if start.node.id() == end.node.id() {
            return None;
        }
        for node in start.node.following_text_runs(&self.node) {
            if let Some(result) = f(&node) {
                return Some(result);
            }
            if node.id() == end.node.id() {
                break;
            }
        }
        None
    }

    pub fn traverse_text<F, T>(&self, mut f: F) -> Option<T>
    where
        F: FnMut(&Node<'a>, &str) -> Option<T>,
    {
        self.walk(|node| {
            let character_lengths = node.data().character_lengths();
            let start_index = if node.id() == self.start.node.id() {
                self.start.character_index
            } else {
                0
            };
            let end_index = if node.id() == self.end.node.id() {
                self.end.character_index
            } else {
                character_lengths.len()
            };
            let value = node.data().value().unwrap();
            let s = if start_index == end_index {
                ""
            } else if start_index == 0 && end_index == character_lengths.len() {
                value
            } else {
                let slice_start = character_lengths[..start_index]
                    .iter()
                    .copied()
                    .map(usize::from)
                    .sum::<usize>();
                let slice_end = slice_start
                    + character_lengths[start_index..end_index]
                        .iter()
                        .copied()
                        .map(usize::from)
                        .sum::<usize>();
                &value[slice_start..slice_end]
            };
            f(node, s)
        })
    }

    pub fn write_text<W: fmt::Write>(&self, mut writer: W) -> fmt::Result {
        if let Some(err) = self.traverse_text(|_, s| writer.write_str(s).err()) {
            Err(err)
        } else {
            Ok(())
        }
    }

    pub fn text(&self) -> String {
        let mut result = String::new();
        self.write_text(&mut result).unwrap();
        result
    }

    /// Returns the range's transformed bounding boxes relative to the tree's
    /// container (e.g. window).
    ///
    /// If the return value is empty, it means that the source tree doesn't
    /// provide enough information to calculate bounding boxes. Otherwise,
    /// there will always be at least one box, even if it's zero-width,
    /// as it is for a degenerate range.
    pub fn bounding_boxes(&self) -> Vec<Rect> {
        let mut result = Vec::new();
        self.walk(|node| {
            let mut rect = match node.data().bounds() {
                Some(rect) => rect,
                None => {
                    return Some(Vec::new());
                }
            };
            let positions = match node.data().character_positions() {
                Some(positions) => positions,
                None => {
                    return Some(Vec::new());
                }
            };
            let widths = match node.data().character_widths() {
                Some(widths) => widths,
                None => {
                    return Some(Vec::new());
                }
            };
            let direction = match node.text_direction() {
                Some(direction) => direction,
                None => {
                    return Some(Vec::new());
                }
            };
            let character_lengths = node.data().character_lengths();
            let start_index = if node.id() == self.start.node.id() {
                self.start.character_index
            } else {
                0
            };
            let end_index = if node.id() == self.end.node.id() {
                self.end.character_index
            } else {
                character_lengths.len()
            };
            if start_index != 0 || end_index != character_lengths.len() {
                let pixel_start = if start_index < character_lengths.len() {
                    positions[start_index]
                } else {
                    positions[start_index - 1] + widths[start_index - 1]
                };
                let pixel_end = if end_index == start_index {
                    pixel_start
                } else {
                    positions[end_index - 1] + widths[end_index - 1]
                };
                let pixel_start = f64::from(pixel_start);
                let pixel_end = f64::from(pixel_end);
                match direction {
                    TextDirection::LeftToRight => {
                        let orig_left = rect.x0;
                        rect.x0 = orig_left + pixel_start;
                        rect.x1 = orig_left + pixel_end;
                    }
                    TextDirection::RightToLeft => {
                        let orig_right = rect.x1;
                        rect.x1 = orig_right - pixel_start;
                        rect.x0 = orig_right - pixel_end;
                    }
                    // Note: The following directions assume that the rectangle,
                    // in the node's coordinate space, is y-down. TBD: Will we
                    // ever encounter a case where this isn't true?
                    TextDirection::TopToBottom => {
                        let orig_top = rect.y0;
                        rect.y0 = orig_top + pixel_start;
                        rect.y1 = orig_top + pixel_end;
                    }
                    TextDirection::BottomToTop => {
                        let orig_bottom = rect.y1;
                        rect.y1 = orig_bottom - pixel_start;
                        rect.y0 = orig_bottom - pixel_end;
                    }
                }
            }
            result.push(node.transform().transform_rect_bbox(rect));
            None
        })
        .unwrap_or(result)
    }

    fn fetch_property<T: alloc::fmt::Debug + PartialEq>(
        &self,
        getter: fn(&Node<'a>) -> T,
    ) -> RangePropertyValue<T> {
        let mut value = None;
        self.walk(|node| {
            let current = getter(node);
            if let Some(value) = &value {
                if *value != current {
                    return Some(RangePropertyValue::Mixed);
                }
            } else {
                value = Some(current);
            }
            None
        })
        .unwrap_or_else(|| RangePropertyValue::Single(value.unwrap()))
    }

    fn fix_start_bias(&mut self) {
        if !self.is_degenerate() {
            self.start = self.start.biased_to_start(&self.node);
        }
    }

    pub fn set_start(&mut self, pos: Position<'a>) {
        assert_eq!(pos.root_node.id(), self.node.id());
        self.start = pos.inner;
        // We use `>=` here because if the two endpoints are equivalent
        // but with a different bias, we want to normalize the bias.
        if self.start.comparable(&self.node) >= self.end.comparable(&self.node) {
            self.end = self.start;
        }
        self.fix_start_bias();
    }

    pub fn set_end(&mut self, pos: Position<'a>) {
        assert_eq!(pos.root_node.id(), self.node.id());
        self.end = pos.inner;
        // We use `>=` here because if the two endpoints are equivalent
        // but with a different bias, we want to normalize the bias.
        if self.start.comparable(&self.node) >= self.end.comparable(&self.node) {
            self.start = self.end;
        }
        self.fix_start_bias();
    }

    pub fn to_text_selection(&self) -> TextSelection {
        TextSelection {
            anchor: self.start.downgrade(),
            focus: self.end.downgrade(),
        }
    }

    pub fn downgrade(&self) -> WeakRange {
        WeakRange {
            node_id: self.node.id(),
            start: self.start.downgrade(),
            end: self.end.downgrade(),
            start_comparable: self.start.comparable(&self.node),
            end_comparable: self.end.comparable(&self.node),
        }
    }
}

impl PartialEq for Range<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.node.id() == other.node.id() && self.start == other.start && self.end == other.end
    }
}

impl Eq for Range<'_> {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeakRange {
    node_id: NodeId,
    start: WeakPosition,
    end: WeakPosition,
    start_comparable: (Vec<usize>, usize),
    end_comparable: (Vec<usize>, usize),
}

impl WeakRange {
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    pub fn start_comparable(&self) -> &(Vec<usize>, usize) {
        &self.start_comparable
    }

    pub fn end_comparable(&self) -> &(Vec<usize>, usize) {
        &self.end_comparable
    }

    pub fn upgrade_node<'a>(&self, tree_state: &'a TreeState) -> Option<Node<'a>> {
        tree_state
            .node_by_id(self.node_id)
            .filter(Node::supports_text_ranges)
    }

    pub fn upgrade<'a>(&self, tree_state: &'a TreeState) -> Option<Range<'a>> {
        let node = self.upgrade_node(tree_state)?;
        let start = InnerPosition::upgrade(tree_state, self.start, self.node_id)?;
        let end = InnerPosition::upgrade(tree_state, self.end, self.node_id)?;
        Some(Range { node, start, end })
    }
}

fn text_node_filter(root_id: NodeId, node: &Node) -> FilterResult {
    if node.id() == root_id || node.role() == Role::TextRun {
        FilterResult::Include
    } else {
        FilterResult::ExcludeNode
    }
}

fn character_index_at_point(node: &Node, point: Point) -> usize {
    // We know the node has a bounding rectangle because it was returned
    // by a hit test.
    let rect = node.data().bounds().unwrap();
    let character_lengths = node.data().character_lengths();
    let positions = match node.data().character_positions() {
        Some(positions) => positions,
        None => {
            return 0;
        }
    };
    let widths = match node.data().character_widths() {
        Some(widths) => widths,
        None => {
            return 0;
        }
    };
    let direction = match node.text_direction() {
        Some(direction) => direction,
        None => {
            return 0;
        }
    };
    for (i, (position, width)) in positions.iter().zip(widths.iter()).enumerate().rev() {
        let relative_pos = match direction {
            TextDirection::LeftToRight => point.x - rect.x0,
            TextDirection::RightToLeft => rect.x1 - point.x,
            // Note: The following directions assume that the rectangle,
            // in the node's coordinate space, is y-down. TBD: Will we
            // ever encounter a case where this isn't true?
            TextDirection::TopToBottom => point.y - rect.y0,
            TextDirection::BottomToTop => rect.y1 - point.y,
        };
        if relative_pos >= f64::from(*position) && relative_pos < f64::from(*position + *width) {
            return i;
        }
    }
    character_lengths.len()
}

macro_rules! inherited_properties {
    ($(($getter:ident, $type:ty, $setter:ident, $test_value_1:expr_2021, $test_value_2:expr_2021)),+) => {
        impl<'a> Node<'a> {
            $(pub fn $getter(&self) -> Option<$type> {
                self.fetch_inherited_property(NodeData::$getter)
            })*
        }
        impl<'a> Position<'a> {
            $(pub fn $getter(&self) -> Option<$type> {
                self.inner.node.$getter()
            })*
        }
        impl<'a> Range<'a> {
            $(pub fn $getter(&self) -> RangePropertyValue<Option<$type>> {
                self.fetch_property(Node::$getter)
            })*
        }
        $(#[cfg(test)]
        mod $getter {
            use accesskit::{Node, NodeId, Role, Tree, TreeId, TreeUpdate};
            use alloc::vec;
            use super::RangePropertyValue;
            use crate::tests::nid;
            #[test]
            fn directly_set() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1)]);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text");
                            node.set_character_lengths([1, 1, 1, 1]);
                            node.$setter($test_value_1);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                let pos = node.document_start();
                assert_eq!(pos.$getter(), Some($test_value_1));
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Single(Some($test_value_1)));
            }
            #[test]
            fn set_on_parent() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1)]);
                            node.$setter($test_value_1);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text");
                            node.set_character_lengths([1, 1, 1, 1]);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                let pos = node.document_start();
                assert_eq!(pos.$getter(), Some($test_value_1));
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Single(Some($test_value_1)));
            }
            #[test]
            fn only_child_overrides_parent() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1)]);
                            node.$setter($test_value_1);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text");
                            node.set_character_lengths([1, 1, 1, 1]);
                            node.$setter($test_value_2);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                assert_eq!(node.$getter(), Some($test_value_1));
                let pos = node.document_start();
                assert_eq!(pos.$getter(), Some($test_value_2));
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Single(Some($test_value_2)));
            }
            #[test]
            fn unset() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1)]);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text");
                            node.set_character_lengths([1, 1, 1, 1]);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                let pos = node.document_start();
                assert_eq!(pos.$getter(), None);
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Single(None));
            }
            #[test]
            fn mixed_some_and_none() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1), NodeId(2)]);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text 1\n");
                            node.set_character_lengths([1, 1, 1, 1, 1, 1, 1]);
                            node.$setter($test_value_1);
                            node
                        }),
                        (NodeId(2), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text 2");
                            node.set_character_lengths([1, 1, 1, 1, 1, 1]);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Mixed);
            }
            #[test]
            fn mixed_one_child_overrides_parent() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1), NodeId(2)]);
                            node.$setter($test_value_1);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text 1\n");
                            node.set_character_lengths([1, 1, 1, 1, 1, 1, 1]);
                            node.$setter($test_value_2);
                            node
                        }),
                        (NodeId(2), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text 2");
                            node.set_character_lengths([1, 1, 1, 1, 1, 1]);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                assert_eq!(node.$getter(), Some($test_value_1));
                let start = node.document_start();
                assert_eq!(start.$getter(), Some($test_value_2));
                let start_range = start.to_degenerate_range();
                assert_eq!(start_range.$getter(), RangePropertyValue::Single(Some($test_value_2)));
                let end = node.document_end();
                assert_eq!(end.$getter(), Some($test_value_1));
                let end_range = end.to_degenerate_range();
                assert_eq!(end_range.$getter(), RangePropertyValue::Single(Some($test_value_1)));
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Mixed);
            }
        })*
    }
}

inherited_properties! {
    (text_direction, TextDirection, set_text_direction, accesskit::TextDirection::LeftToRight, accesskit::TextDirection::RightToLeft),
    (font_family, &'a str, set_font_family, "Noto", "Inconsolata"),
    (language, &'a str, set_language, "en", "fr"),
    (font_size, f32, set_font_size, 12.0, 24.0),
    (font_weight, f32, set_font_weight, 400.0, 700.0),
    (background_color, Color, set_background_color, accesskit::Color { red: 255, green: 255, blue: 255, alpha: 255 }, accesskit::Color { red: 255, green: 0, blue: 0, alpha: 255 }),
    (foreground_color, Color, set_foreground_color, accesskit::Color { red: 0, green: 0, blue: 0, alpha: 255 }, accesskit::Color { red: 0, green: 0, blue: 255, alpha: 255 }),
    (overline, TextDecoration, set_overline, crate::text::tests::TEST_TEXT_DECORATION_1, crate::text::tests::TEST_TEXT_DECORATION_2),
    (strikethrough, TextDecoration, set_strikethrough, crate::text::tests::TEST_TEXT_DECORATION_2, crate::text::tests::TEST_TEXT_DECORATION_3),
    (underline, TextDecoration, set_underline, crate::text::tests::TEST_TEXT_DECORATION_3, crate::text::tests::TEST_TEXT_DECORATION_4),
    (text_align, TextAlign, set_text_align, accesskit::TextAlign::Left, accesskit::TextAlign::Justify),
    (vertical_offset, VerticalOffset, set_vertical_offset, accesskit::VerticalOffset::Subscript, accesskit::VerticalOffset::Superscript)
}

macro_rules! inherited_flags {
    ($(($getter:ident, $setter:ident)),+) => {
        impl<'a> Node<'a> {
            $(pub fn $getter(&self) -> bool {
                self.fetch_inherited_flag(NodeData::$getter)
            })*
        }
        impl<'a> Position<'a> {
            $(pub fn $getter(&self) -> bool {
                self.inner.node.$getter()
            })*
        }
        impl<'a> Range<'a> {
            $(pub fn $getter(&self) -> RangePropertyValue<bool> {
                self.fetch_property(Node::$getter)
            })*
        }
        $(#[cfg(test)]
        mod $getter {
            use accesskit::{Node, NodeId, Role, Tree, TreeId, TreeUpdate};
            use alloc::vec;
            use super::RangePropertyValue;
            use crate::tests::nid;
            #[test]
            fn directly_set() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1)]);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text");
                            node.set_character_lengths([1, 1, 1, 1]);
                            node.$setter();
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                let pos = node.document_start();
                assert!(pos.$getter());
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Single(true));
            }
            #[test]
            fn set_on_parent() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1)]);
                            node.$setter();
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text");
                            node.set_character_lengths([1, 1, 1, 1]);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                let pos = node.document_start();
                assert!(pos.$getter());
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Single(true));
            }
            #[test]
            fn unset() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1)]);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text");
                            node.set_character_lengths([1, 1, 1, 1]);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                let pos = node.document_start();
                assert!(!pos.$getter());
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Single(false));
            }
            #[test]
            fn mixed() {
                let update = TreeUpdate {
                    nodes: vec![
                        (NodeId(0), {
                            let mut node = Node::new(Role::TextInput);
                            node.set_children(vec![NodeId(1), NodeId(2)]);
                            node
                        }),
                        (NodeId(1), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text 1\n");
                            node.set_character_lengths([1, 1, 1, 1, 1, 1, 1]);
                            node.$setter();
                            node
                        }),
                        (NodeId(2), {
                            let mut node = Node::new(Role::TextRun);
                            node.set_value("text 2");
                            node.set_character_lengths([1, 1, 1, 1, 1, 1]);
                            node
                        }),
                    ],
                    tree: Some(Tree::new(NodeId(0))),
                    tree_id: TreeId::ROOT,
                    focus: NodeId(0),
                };
                let tree = crate::Tree::new(update, false);
                let state = tree.state();
                let node = state.node_by_id(nid(NodeId(0))).unwrap();
                let range = node.document_range();
                assert_eq!(range.$getter(), RangePropertyValue::Mixed);
            }
        })*
    }
}

inherited_flags! {
    (is_italic, set_italic)
}

impl<'a> Node<'a> {
    fn text_attributes_differ(&self, other: &Self) -> bool {
        self.font_family() != other.font_family()
            || self.language() != other.language()
            || self.font_size() != other.font_size()
            || self.font_weight() != other.font_weight()
            || self.background_color() != other.background_color()
            || self.foreground_color() != other.foreground_color()
            || self.overline() != other.overline()
            || self.strikethrough() != other.strikethrough()
            || self.underline() != other.underline()
            || self.text_align() != other.text_align()
            || self.vertical_offset() != other.vertical_offset()
        // TODO: more attributes
    }

    pub(crate) fn text_runs(&self) -> impl DoubleEndedIterator<Item = Node<'a>> + use<'a> {
        let id = self.id();
        self.filtered_children(move |node| text_node_filter(id, node))
    }

    fn following_text_runs(
        &self,
        root_node: &Node,
    ) -> impl DoubleEndedIterator<Item = Node<'a>> + use<'a> {
        let id = root_node.id();
        self.following_filtered_siblings(move |node| text_node_filter(id, node))
    }

    fn preceding_text_runs(
        &self,
        root_node: &Node,
    ) -> impl DoubleEndedIterator<Item = Node<'a>> + use<'a> {
        let id = root_node.id();
        self.preceding_filtered_siblings(move |node| text_node_filter(id, node))
    }

    pub fn supports_text_ranges(&self) -> bool {
        (self.is_text_input()
            || matches!(
                self.role(),
                Role::Label
                    | Role::Document
                    | Role::Terminal
                    // Text blocks of a document whose text runs are their
                    // children, so a screen reader reads each by character,
                    // word and line.
                    | Role::Paragraph
                    | Role::Heading
                    | Role::Code
                    | Role::Cell
                    | Role::ColumnHeader
                    | Role::RowHeader
            ))
            && self.text_runs().next().is_some()
    }

    fn document_start_inner(&self) -> InnerPosition<'a> {
        let node = self.text_runs().next().unwrap();
        InnerPosition {
            node,
            character_index: 0,
        }
    }

    pub fn document_start(&self) -> Position<'a> {
        Position {
            root_node: *self,
            inner: self.document_start_inner(),
        }
    }

    fn document_end_inner(&self) -> InnerPosition<'a> {
        let node = self.text_runs().next_back().unwrap();
        InnerPosition {
            node,
            character_index: node.data().character_lengths().len(),
        }
    }

    pub fn document_end(&self) -> Position<'a> {
        Position {
            root_node: *self,
            inner: self.document_end_inner(),
        }
    }

    pub fn document_range(&self) -> Range<'_> {
        let start = self.document_start_inner();
        let end = self.document_end_inner();
        Range::new(*self, start, end)
    }

    pub fn has_text_selection(&self) -> bool {
        self.data().text_selection().is_some()
    }

    pub fn text_selection(&self) -> Option<Range<'_>> {
        let id = self.id;
        self.data().text_selection().map(|selection| {
            let anchor =
                InnerPosition::clamped_upgrade(self.tree_state, selection.anchor, id).unwrap();
            let focus =
                InnerPosition::clamped_upgrade(self.tree_state, selection.focus, id).unwrap();
            Range::new(*self, anchor, focus)
        })
    }

    pub fn text_selection_anchor(&self) -> Option<Position<'_>> {
        let id = self.id;
        self.data().text_selection().map(|selection| {
            let anchor =
                InnerPosition::clamped_upgrade(self.tree_state, selection.anchor, id).unwrap();
            Position {
                root_node: *self,
                inner: anchor,
            }
        })
    }

    pub fn text_selection_focus(&self) -> Option<Position<'_>> {
        let id = self.id;
        self.data().text_selection().map(|selection| {
            let focus =
                InnerPosition::clamped_upgrade(self.tree_state, selection.focus, id).unwrap();
            Position {
                root_node: *self,
                inner: focus,
            }
        })
    }

    /// Returns the nearest text position to the given point
    /// in this node's coordinate space.
    pub fn text_position_at_point(&self, point: Point) -> Position<'_> {
        let id = self.id();
        if let Some((node, point)) = self.hit_test(point, &move |node| text_node_filter(id, node)) {
            if node.role() == Role::TextRun {
                let pos = InnerPosition {
                    node,
                    character_index: character_index_at_point(&node, point),
                };
                return Position {
                    root_node: *self,
                    inner: pos,
                };
            }
        }

        // The following tests can assume that the point is not within
        // any text run.

        if let Some(node) = self.text_runs().next() {
            if let Some(rect) = node.bounding_box_in_coordinate_space(self) {
                let origin = rect.origin();
                if point.x < origin.x || point.y < origin.y {
                    return self.document_start();
                }
            }
        }

        for node in self.text_runs().rev() {
            if let Some(rect) = node.bounding_box_in_coordinate_space(self) {
                if let Some(direction) = node.text_direction() {
                    let is_past_end = match direction {
                        TextDirection::LeftToRight => {
                            point.y >= rect.y0 && point.y < rect.y1 && point.x >= rect.x1
                        }
                        TextDirection::RightToLeft => {
                            point.y >= rect.y0 && point.y < rect.y1 && point.x < rect.x0
                        }
                        // Note: The following directions assume that the rectangle,
                        // in the root node's coordinate space, is y-down. TBD: Will we
                        // ever encounter a case where this isn't true?
                        TextDirection::TopToBottom => {
                            point.x >= rect.x0 && point.x < rect.x1 && point.y >= rect.y1
                        }
                        TextDirection::BottomToTop => {
                            point.x >= rect.x0 && point.x < rect.x1 && point.y < rect.y0
                        }
                    };
                    if is_past_end {
                        return Position {
                            root_node: *self,
                            inner: InnerPosition {
                                node,
                                character_index: node.data().character_lengths().len(),
                            },
                        };
                    }
                }
            }
        }

        self.document_end()
    }

    pub fn line_range_from_index(&self, line_index: usize) -> Option<Range<'_>> {
        let mut pos = self.document_start();

        if line_index > 0 {
            if pos.is_document_end() || pos.forward_to_line_end().is_document_end() {
                return None;
            }
            for _ in 0..line_index {
                if pos.is_document_end() {
                    return None;
                }
                pos = pos.forward_to_line_start();
            }
        }

        let end = if pos.is_document_end() {
            pos
        } else {
            pos.forward_to_line_end()
        };
        Some(Range::new(*self, pos.inner, end.inner))
    }

    pub fn text_position_from_global_usv_index(&self, index: usize) -> Option<Position<'_>> {
        let mut total_length = 0usize;
        for node in self.text_runs() {
            let node_text = node.data().value().unwrap();
            let node_text_length = node_text.chars().count();
            let new_total_length = total_length + node_text_length;
            if index >= total_length && index < new_total_length {
                let index = index - total_length;
                let mut utf8_length = 0usize;
                let mut usv_length = 0usize;
                for (character_index, utf8_char_length) in
                    node.data().character_lengths().iter().enumerate()
                {
                    let new_utf8_length = utf8_length + (*utf8_char_length as usize);
                    let char_str = &node_text[utf8_length..new_utf8_length];
                    let usv_char_length = char_str.chars().count();
                    let new_usv_length = usv_length + usv_char_length;
                    if index >= usv_length && index < new_usv_length {
                        return Some(Position {
                            root_node: *self,
                            inner: InnerPosition {
                                node,
                                character_index,
                            },
                        });
                    }
                    utf8_length = new_utf8_length;
                    usv_length = new_usv_length;
                }
                panic!("index out of range");
            }
            total_length = new_total_length;
        }
        if index == total_length {
            return Some(self.document_end());
        }
        None
    }

    pub fn text_position_from_global_utf16_index(&self, index: usize) -> Option<Position<'_>> {
        let mut total_length = 0usize;
        for node in self.text_runs() {
            let node_text = node.data().value().unwrap();
            let node_text_length = node_text.chars().map(char::len_utf16).sum::<usize>();
            let new_total_length = total_length + node_text_length;
            if index >= total_length && index < new_total_length {
                let index = index - total_length;
                let mut utf8_length = 0usize;
                let mut utf16_length = 0usize;
                for (character_index, utf8_char_length) in
                    node.data().character_lengths().iter().enumerate()
                {
                    let new_utf8_length = utf8_length + (*utf8_char_length as usize);
                    let char_str = &node_text[utf8_length..new_utf8_length];
                    let utf16_char_length = char_str.chars().map(char::len_utf16).sum::<usize>();
                    let new_utf16_length = utf16_length + utf16_char_length;
                    if index >= utf16_length && index < new_utf16_length {
                        return Some(Position {
                            root_node: *self,
                            inner: InnerPosition {
                                node,
                                character_index,
                            },
                        });
                    }
                    utf8_length = new_utf8_length;
                    utf16_length = new_utf16_length;
                }
                panic!("index out of range");
            }
            total_length = new_total_length;
        }
        if index == total_length {
            return Some(self.document_end());
        }
        None
    }
}

