// Copyright 2021 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

#![no_std]

extern crate alloc;

pub(crate) mod tree;
pub use tree::{ChangeHandler as TreeChangeHandler, State as TreeState, Tree};

pub(crate) mod node;
pub use node::{Node, NodeId};

pub(crate) mod filters;
pub use filters::{FilterResult, common_filter, common_filter_with_root_exception};

pub(crate) mod iterators;

pub(crate) mod text;
pub use text::{
    Position as TextPosition, Range as TextRange, RangePropertyValue as TextRangePropertyValue,
    WeakRange as WeakTextRange,
};

