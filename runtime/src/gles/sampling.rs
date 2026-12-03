use super::{symbol, Host};
use std::collections::HashMap;
use std::io;

const TEXTURE_2D: u32 = 0x0de1;
const TEXTURE_CUBE_MAP: u32 = 0x8513;
const MIN_FILTER: u32 = 0x2801;
const NEAREST: i32 = 0x2600;
const NEAREST_MIPMAP_LINEAR: i32 = 0x2702;

#[derive(Default)]
pub(super) struct Sampling {
    filters: HashMap<u32, Filter>,
}

#[derive(PartialEq, Eq)]
enum Filter {
    BaseOnly,
    Mipmaps,
    Explicit,
}

impl Sampling {
    pub(super) fn parameter(
        &mut self,
        host: &Host,
        target: u32,
        name: u32,
        value: i32,
    ) -> io::Result<()> {
        gl!(
            host,
            c"glTexParameteri",
            (u32, u32, i32),
            target,
            name,
            value
        );
        if name == MIN_FILTER && matches!(value, 0x2600 | 0x2601 | 0x2700..=0x2703) {
            if let Some(texture) = bound_texture(host, target)? {
                self.filters.insert(texture, Filter::Explicit);
            }
        }
        Ok(())
    }

    pub(super) fn image(&mut self, host: &Host, target: u32, level: u32) -> io::Result<()> {
        let target = match target {
            0x8515..=0x851a => TEXTURE_CUBE_MAP,
            target => target,
        };
        if level != 0 {
            return self.mipmaps(host, target);
        }
        if let Some(texture) = bound_texture(host, target)? {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.filters.entry(texture) {
                // Some legacy clients provide only a base image and leave the minification
                // filter unset. Sample the base on those textures so they remain complete.
                gl!(
                    host,
                    c"glTexParameteri",
                    (u32, u32, i32),
                    target,
                    MIN_FILTER,
                    NEAREST
                );
                entry.insert(Filter::BaseOnly);
            }
        }
        Ok(())
    }

    pub(super) fn mipmaps(&mut self, host: &Host, target: u32) -> io::Result<()> {
        if let Some(texture) = bound_texture(host, target)? {
            let filter = self.filters.entry(texture).or_insert(Filter::Mipmaps);
            if *filter == Filter::BaseOnly {
                gl!(
                    host,
                    c"glTexParameteri",
                    (u32, u32, i32),
                    target,
                    MIN_FILTER,
                    NEAREST_MIPMAP_LINEAR
                );
                *filter = Filter::Mipmaps;
            }
        }
        Ok(())
    }

    pub(super) fn delete(&mut self, textures: &[u32]) {
        for texture in textures {
            self.filters.remove(texture);
        }
    }
}

fn bound_texture(host: &Host, target: u32) -> io::Result<Option<u32>> {
    let binding = match target {
        TEXTURE_2D => 0x8069,       // GL_TEXTURE_BINDING_2D
        TEXTURE_CUBE_MAP => 0x8514, // GL_TEXTURE_BINDING_CUBE_MAP
        _ => return Ok(None),
    };
    let mut texture = 0i32;
    gl!(
        host,
        c"glGetIntegerv",
        (u32, *mut i32),
        binding,
        &mut texture
    );
    Ok((texture != 0).then_some(texture as u32))
}
