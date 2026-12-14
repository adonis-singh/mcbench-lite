// Modified for gpui-pre (snapshot of zed@d2a4fb6): adapt device queues and sRGB detection to wgpu 30.0.1.
use anyhow::{Context as _, Result};
use etagere::{BucketedAtlasAllocator, size2};
use gpui::{
    AtlasBackend, AtlasKey, AtlasState, AtlasTextureId, AtlasTextureKind, AtlasTextureList,
    AtlasTile, Bounds, DevicePixels, PlatformAtlas, Point, Size,
};
use parking_lot::Mutex;
use std::{borrow::Cow, ops, sync::Arc};

use crate::WgpuContext;

fn device_size_to_etagere(size: Size<DevicePixels>) -> etagere::Size {
    size2(size.width.0, size.height.0)
}

fn etagere_point_to_device(point: etagere::Point) -> Point<DevicePixels> {
    Point {
        x: DevicePixels(point.x),
        y: DevicePixels(point.y),
    }
}

pub struct WgpuAtlas(Arc<Mutex<AtlasState<WgpuAtlasTextures>>>);

/// A dedicated tile borrowing a texture from another renderer on this device.
/// Releasing the tile must not put that renderer's texture in the atlas pool.
pub struct ImportedTile {
    atlas: std::sync::Weak<Mutex<AtlasState<WgpuAtlasTextures>>>,
    tile: AtlasTile,
    generation: u64,
}

impl ImportedTile {
    pub fn tile(&self) -> AtlasTile {
        self.tile
    }
}

impl Drop for ImportedTile {
    fn drop(&mut self) {
        let Some(atlas) = self.atlas.upgrade() else {
            return;
        };
        let mut state = atlas.lock();
        let id = self.tile.texture_id;
        let textures = &mut state.backend.storage[id.kind];
        let index = id.index as usize;
        if let Some(slot) = textures.textures.get_mut(index)
            && slot
                .as_ref()
                .is_some_and(|t| t.generation == self.generation)
        {
            *slot = None;
            textures.free_list.push(index);
        }
    }
}

struct RecycledTexture {
    size: Size<DevicePixels>,
    format: wgpu::TextureFormat,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct WgpuAtlasTextures {
    context: WgpuContext,
    storage: WgpuAtlasStorage,
    recycled: Option<RecycledTexture>,
    next_texture_generation: u64,
}

pub struct WgpuTextureInfo {
    pub view: wgpu::TextureView,
    /// Distinguishes new textures that reuse an [`AtlasTextureId`].
    pub generation: u64,
}

impl WgpuAtlas {
    pub fn from_context(context: &WgpuContext) -> Self {
        Self(Arc::new(Mutex::new(AtlasState::new(WgpuAtlasTextures {
            context: context.clone(),
            storage: WgpuAtlasStorage::default(),
            recycled: None,
            next_texture_generation: 0,
        }))))
    }

    pub fn context(&self) -> WgpuContext {
        self.0.lock().backend.context.clone()
    }

    /// The caller retains the image until the scene using it has been submitted.
    /// A frame from a lost device cannot be bound to the replacement device.
    pub fn import_texture(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
    ) -> Option<ImportedTile> {
        let mut state = self.0.lock();
        let backend = &mut state.backend;
        if backend.context.device.as_ref() != device {
            return None;
        }
        let texture = view.texture();
        let size = Size {
            width: DevicePixels(texture.width() as i32),
            height: DevicePixels(texture.height() as i32),
        };
        let id = backend.insert_page(
            AtlasTextureKind::Polychrome,
            size,
            texture.clone(),
            view.clone(),
            None,
        );
        let tile = AtlasTile {
            texture_id: id,
            tile_id: gpui::TileId(0),
            padding: 0,
            bounds: Bounds {
                origin: Point::default(),
                size,
            },
        };
        Some(ImportedTile {
            atlas: Arc::downgrade(&self.0),
            tile,
            generation: backend.storage.get(id).unwrap().generation,
        })
    }

    pub fn before_frame(&self) {
        // Uploads are submitted directly to the wgpu queue in `upload_texture`
        // (zero staging copy for Bgra8Unorm/R8Unorm).
    }

    /// Returns the view backing `id`, or `None` once every tile in it has been
    /// removed. A scene can still reference such a texture when a cached view
    /// replays a paint from before the image was dropped, so callers must skip
    /// those sprites rather than assume the texture exists.
    pub fn get_texture_info(&self, id: AtlasTextureId) -> Option<WgpuTextureInfo> {
        let lock = self.0.lock();
        let texture = lock.backend.storage.get(id)?;
        Some(WgpuTextureInfo {
            view: texture.view.clone(),
            generation: texture.generation,
        })
    }

    /// Clears all cached textures and tiles, forcing them to be recreated.
    /// Use this for incremental recovery when the device is still valid.
    pub fn clear(&self) {
        self.0.lock().clear(|textures| {
            textures.storage = WgpuAtlasStorage::default();
            textures.recycled = None;
        });
    }

    /// Handles device lost by clearing all textures and cached tiles.
    /// The atlas will lazily recreate textures as needed on subsequent frames.
    pub fn handle_device_lost(&self, context: &WgpuContext) {
        self.0.lock().clear(|textures| {
            textures.context = context.clone();
            textures.storage = WgpuAtlasStorage::default();
            textures.recycled = None;
        });
    }
}

impl PlatformAtlas for WgpuAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        self.0.lock().get_or_insert_with(key, build)
    }

    fn remove(&self, key: &AtlasKey) {
        self.0.lock().remove(key);
    }
}

impl AtlasBackend for WgpuAtlasTextures {
    fn insert(
        &mut self,
        kind: AtlasTextureKind,
        size: Size<DevicePixels>,
        bytes: &[u8],
    ) -> Result<AtlasTile> {
        let tile = self.allocate(size, kind).context("failed to allocate")?;
        self.upload_texture(tile.texture_id, tile.bounds, bytes);
        Ok(tile)
    }

    fn remove(&mut self, tile: AtlasTile) {
        let id = tile.texture_id;
        let Some(texture_slot) = self.storage[id.kind].textures.get_mut(id.index as usize) else {
            return;
        };

        if let Some(mut texture) = texture_slot.take() {
            texture
                .allocator
                .as_mut()
                .expect("owned atlas tile")
                .deallocate(tile.tile_id.into());
            texture.decrement_ref_count();
            if texture.is_unreferenced() {
                self.storage[id.kind]
                    .free_list
                    .push(texture.id.index as usize);
                self.recycled = Some(RecycledTexture {
                    size: texture.size,
                    format: texture.format,
                    texture: texture.texture,
                    view: texture.view,
                });
            } else {
                *texture_slot = Some(texture);
            }
        }
    }
}

impl WgpuAtlasTextures {
    fn allocate(
        &mut self,
        size: Size<DevicePixels>,
        texture_kind: AtlasTextureKind,
    ) -> Option<AtlasTile> {
        {
            let textures = &mut self.storage[texture_kind];

            if let Some(tile) = textures
                .iter_mut()
                .rev()
                .find_map(|texture| texture.allocate(size))
            {
                return Some(tile);
            }
        }

        let texture = self.push_texture(size, texture_kind);
        texture.allocate(size)
    }

    fn push_texture(
        &mut self,
        min_size: Size<DevicePixels>,
        kind: AtlasTextureKind,
    ) -> &mut WgpuAtlasTexture {
        const DEFAULT_ATLAS_SIZE: Size<DevicePixels> = Size {
            width: DevicePixels(1024),
            height: DevicePixels(1024),
        };
        let max_texture_size = self.context.device.limits().max_texture_dimension_2d as i32;
        let max_atlas_size = Size {
            width: DevicePixels(max_texture_size),
            height: DevicePixels(max_texture_size),
        };

        let size = min_size.min(&max_atlas_size).max(&DEFAULT_ATLAS_SIZE);
        let format = match kind {
            AtlasTextureKind::Monochrome => wgpu::TextureFormat::R8Unorm,
            AtlasTextureKind::Subpixel | AtlasTextureKind::Polychrome => {
                self.context.color_texture_format()
            }
        };

        let (texture, view) = match self.recycled.take() {
            Some(recycled) if recycled.size == size && recycled.format == format => {
                (recycled.texture, recycled.view)
            }
            _ => {
                let texture = self
                    .context
                    .device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("atlas"),
                        size: wgpu::Extent3d {
                            width: size.width.0 as u32,
                            height: size.height.0 as u32,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                (texture, view)
            }
        };

        let allocator = BucketedAtlasAllocator::new(device_size_to_etagere(size));
        let id = self.insert_page(kind, size, texture, view, Some(allocator));
        self.storage[kind].textures[id.index as usize]
            .as_mut()
            .unwrap()
    }

    fn insert_page(
        &mut self,
        kind: AtlasTextureKind,
        size: Size<DevicePixels>,
        texture: wgpu::Texture,
        view: wgpu::TextureView,
        allocator: Option<BucketedAtlasAllocator>,
    ) -> AtlasTextureId {
        let texture_list = &mut self.storage[kind];
        let index = texture_list.free_list.pop();
        let generation = self.next_texture_generation;
        self.next_texture_generation = self.next_texture_generation.wrapping_add(1);

        let atlas_texture = WgpuAtlasTexture {
            id: AtlasTextureId {
                index: index.unwrap_or(texture_list.textures.len()) as u32,
                kind,
            },
            generation,
            size,
            allocator,
            format: texture.format(),
            texture,
            view,
            live_atlas_keys: 0,
        };

        let id = atlas_texture.id;
        if let Some(ix) = index {
            texture_list.textures[ix] = Some(atlas_texture);
        } else {
            texture_list.textures.push(Some(atlas_texture));
        }
        id
    }

    fn upload_texture(&mut self, id: AtlasTextureId, bounds: Bounds<DevicePixels>, bytes: &[u8]) {
        let Some(texture) = self.storage.get(id) else {
            return;
        };
        let bytes_per_pixel = texture.bytes_per_pixel();
        let swizzled: Option<Vec<u8>> = match texture.format {
            wgpu::TextureFormat::Rgba8Unorm => {
                let mut data = bytes.to_vec();
                for pixel in data.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                Some(data)
            }
            _ => None,
        };
        let data = swizzled.as_deref().unwrap_or(bytes);
        self.context.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: bounds.origin.x.0 as u32,
                    y: bounds.origin.y.0 as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bounds.size.width.0 as u32 * bytes_per_pixel as u32),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: bounds.size.width.0 as u32,
                height: bounds.size.height.0 as u32,
                depth_or_array_layers: 1,
            },
        );
    }
}

#[derive(Default)]
struct WgpuAtlasStorage {
    monochrome_textures: AtlasTextureList<WgpuAtlasTexture>,
    subpixel_textures: AtlasTextureList<WgpuAtlasTexture>,
    polychrome_textures: AtlasTextureList<WgpuAtlasTexture>,
}

impl ops::Index<AtlasTextureKind> for WgpuAtlasStorage {
    type Output = AtlasTextureList<WgpuAtlasTexture>;
    fn index(&self, kind: AtlasTextureKind) -> &Self::Output {
        match kind {
            AtlasTextureKind::Monochrome => &self.monochrome_textures,
            AtlasTextureKind::Subpixel => &self.subpixel_textures,
            AtlasTextureKind::Polychrome => &self.polychrome_textures,
        }
    }
}

impl ops::IndexMut<AtlasTextureKind> for WgpuAtlasStorage {
    fn index_mut(&mut self, kind: AtlasTextureKind) -> &mut Self::Output {
        match kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Subpixel => &mut self.subpixel_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
        }
    }
}

impl WgpuAtlasStorage {
    fn get(&self, id: AtlasTextureId) -> Option<&WgpuAtlasTexture> {
        self[id.kind]
            .textures
            .get(id.index as usize)
            .and_then(|t| t.as_ref())
    }
}

struct WgpuAtlasTexture {
    id: AtlasTextureId,
    generation: u64,
    size: Size<DevicePixels>,
    allocator: Option<BucketedAtlasAllocator>,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    format: wgpu::TextureFormat,
    live_atlas_keys: u32,
}

impl WgpuAtlasTexture {
    fn allocate(&mut self, size: Size<DevicePixels>) -> Option<AtlasTile> {
        let allocation = self
            .allocator
            .as_mut()?
            .allocate(device_size_to_etagere(size))?;
        let tile = AtlasTile {
            texture_id: self.id,
            tile_id: allocation.id.into(),
            padding: 0,
            bounds: Bounds {
                origin: etagere_point_to_device(allocation.rectangle.min),
                size,
            },
        };
        self.live_atlas_keys += 1;
        Some(tile)
    }

    fn bytes_per_pixel(&self) -> u8 {
        match self.format {
            wgpu::TextureFormat::R8Unorm => 1,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm => 4,
            _ => 4,
        }
    }

    fn decrement_ref_count(&mut self) {
        self.live_atlas_keys -= 1;
    }

    fn is_unreferenced(&self) -> bool {
        self.live_atlas_keys == 0
    }
}
