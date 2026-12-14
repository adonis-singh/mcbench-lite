// Copyright 2026 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

use accesskit_atspi_common::{CacheNode, Error, NodeIdOrRoot, PlatformNode, PlatformRoot};
use atspi::{CacheItem, ObjectRef, ObjectRefOwned};
use std::sync::{Arc, OnceLock};
use zbus::{
    fdo, interface,
    names::{OwnedUniqueName, UniqueName},
};

use super::map_root_error;
use crate::atspi::ObjectId;

pub(crate) fn object_ref(bus_name: &UniqueName, id: ObjectId) -> ObjectRefOwned {
    ObjectRef::new_owned(bus_name.to_owned(), id.path())
}

pub(crate) fn cache_item_for_node(
    bus_name: &UniqueName,
    node: &PlatformNode,
) -> Result<CacheItem, Error> {
    Ok(cache_item(bus_name, node.cache_node()?))
}

fn cache_item(bus_name: &UniqueName, node: CacheNode) -> CacheItem {
    let parent = match node.parent {
        NodeIdOrRoot::Root => ObjectId::Root,
        NodeIdOrRoot::Node(node_id) => ObjectId::Node {
            adapter: node.adapter_id,
            node: node_id,
        },
    };
    CacheItem {
        object: object_ref(
            bus_name,
            ObjectId::Node {
                adapter: node.adapter_id,
                node: node.id,
            },
        ),
        app: object_ref(bus_name, ObjectId::Root),
        parent: object_ref(bus_name, parent),
        index: node.index_in_parent,
        children: node.child_count,
        ifaces: node.interfaces,
        short_name: node.name,
        role: node.role,
        name: node.description,
        states: node.states,
    }
}

fn application_cache_item(
    bus_name: &UniqueName,
    root: &PlatformRoot,
    desktop: ObjectRefOwned,
) -> Result<CacheItem, Error> {
    Ok(CacheItem {
        object: object_ref(bus_name, ObjectId::Root),
        app: object_ref(bus_name, ObjectId::Root),
        parent: desktop,
        index: root.index_in_parent(),
        children: root.child_count()?,
        ifaces: root.interfaces(),
        short_name: root.name()?,
        role: root.role(),
        name: root.description()?,
        states: root.state(),
    })
}

pub(crate) struct CacheInterface {
    bus_name: OwnedUniqueName,
    root: PlatformRoot,
    desktop: Arc<OnceLock<ObjectRefOwned>>,
}

impl CacheInterface {
    pub fn new(
        bus_name: OwnedUniqueName,
        root: PlatformRoot,
        desktop: Arc<OnceLock<ObjectRefOwned>>,
    ) -> Self {
        Self {
            bus_name,
            root,
            desktop,
        }
    }

    fn items(&self) -> Result<Vec<CacheItem>, Error> {
        let bus_name = self.bus_name.inner();
        let descendants: Vec<CacheItem> = self
            .root
            .map_descendant_cache_nodes(|node| cache_item(bus_name, node))?;

        let desktop = self.desktop.get().cloned().unwrap_or_default();
        let mut items = Vec::with_capacity(descendants.len() + 1);
        items.push(application_cache_item(bus_name, &self.root, desktop)?);
        items.extend(descendants);
        Ok(items)
    }
}

#[interface(name = "org.a11y.atspi.Cache")]
impl CacheInterface {
    fn get_items(&self) -> fdo::Result<Vec<CacheItem>> {
        self.items().map_err(map_root_error)
    }
}

