use std::{collections::VecDeque, sync::Arc};

use collections::{HashMap, HashSet};
use gpui::{
    App, BorrowAppContext, Context, EntityId, Global, ImageSource, Pixels, RenderImage,
    SMOOTH_SVG_SCALE_FACTOR, Size, Styled as _, Task, WeakEntity, img, px, size,
};
use markdown::math::{MAX_MATH_SOURCE_BYTES, render_math_svg_with_color};
use theme::ActiveTheme as _;

use crate::Editor;

pub(crate) const MAX_MATH_CACHE_ENTRIES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MathCacheKey {
    pub(crate) latex: String,
    pub(crate) display: bool,
    pub(crate) hex_color: String,
}

#[derive(Clone, Debug)]
pub(crate) enum MathCacheState {
    Pending,
    Ready {
        image: Arc<RenderImage>,
        logical_size: Size<Pixels>,
    },
    Failed(String),
}

pub(crate) struct MathSvgCache {
    generation: u64,
    active_editors: HashSet<EntityId>,
    entries: HashMap<MathCacheKey, MathCacheState>,
    order: VecDeque<MathCacheKey>,
    tasks: HashMap<MathCacheKey, Task<()>>,
    waiters: HashMap<MathCacheKey, HashSet<WeakEntity<Editor>>>,
}

impl Global for MathSvgCache {}

impl Default for MathSvgCache {
    fn default() -> Self {
        Self {
            generation: 1,
            active_editors: HashSet::default(),
            entries: HashMap::default(),
            order: VecDeque::new(),
            tasks: HashMap::default(),
            waiters: HashMap::default(),
        }
    }
}

impl MathSvgCache {
    pub(crate) fn release_editor(editor_id: EntityId, cx: &mut App) {
        let Some(mut cache) = cx.try_global::<Self>().map(|_| ()) else {
            return;
        };
        let _ = &mut cache;
        let should_clear = cx.update_global::<Self, bool>(|cache, _| {
            cache.active_editors.remove(&editor_id);
            cache.active_editors.is_empty()
        });
        if should_clear {
            // Take temporary ownership via update_global / clear directly.
            let drained = cx.update_global::<Self, Vec<(Arc<RenderImage>,)>>(|cache, _| {
                cache.generation += 1;
                cache.tasks.clear();
                cache.waiters.clear();
                cache.order.clear();
                cache
                    .entries
                    .drain()
                    .filter_map(|(_, state)| match state {
                        MathCacheState::Ready { image, .. } => Some((image,)),
                        _ => None,
                    })
                    .collect()
            });
            for (image,) in drained {
                cx.drop_image(image, None);
            }
        }
    }

    pub(crate) fn is_ready_global(latex: &str, display: bool, hex_color: &str, cx: &App) -> bool {
        let Some(cache) = cx.try_global::<Self>() else {
            return false;
        };
        matches!(
            cache.entries.get(&MathCacheKey {
                latex: latex.to_string(),
                display,
                hex_color: hex_color.to_string(),
            }),
            Some(MathCacheState::Ready { .. })
        )
    }

    pub(crate) fn get_or_request_global(
        latex: &str,
        display: bool,
        hex_color: &str,
        cx: &mut Context<Editor>,
    ) -> MathCacheState {
        if latex.len() > MAX_MATH_SOURCE_BYTES {
            return MathCacheState::Failed("公式超出长度预算".into());
        }
        let editor_id = cx.entity_id();
        let editor_weak = cx.weak_entity();
        let key = MathCacheKey {
            latex: latex.to_string(),
            display,
            hex_color: hex_color.to_string(),
        };

        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }

        enum CacheLookup {
            Hit(MathCacheState),
            Spawn { generation: u64 },
        }

        let lookup = cx.update_global::<Self, CacheLookup>(|cache, _| {
            cache.active_editors.insert(editor_id);
            if let Some(state) = cache.entries.get(&key) {
                if matches!(state, MathCacheState::Pending) {
                    cache
                        .waiters
                        .entry(key.clone())
                        .or_default()
                        .insert(editor_weak.clone());
                }
                return CacheLookup::Hit(state.clone());
            }
            CacheLookup::Spawn {
                generation: cache.generation,
            }
        });

        let generation = match lookup {
            CacheLookup::Hit(state) => return state,
            CacheLookup::Spawn { generation } => generation,
        };

        // Evict oldest entry while outside global borrow when dropping image.
        let evicted = cx.update_global::<Self, Vec<Arc<RenderImage>>>(|cache, _| {
            let mut dropped = Vec::new();
            while cache.order.len() >= MAX_MATH_CACHE_ENTRIES {
                let Some(oldest) = cache.order.pop_front() else {
                    break;
                };
                cache.tasks.remove(&oldest);
                cache.waiters.remove(&oldest);
                if let Some(MathCacheState::Ready { image, .. }) = cache.entries.remove(&oldest) {
                    dropped.push(image);
                }
            }
            cache.entries.insert(key.clone(), MathCacheState::Pending);
            cache.order.push_back(key.clone());
            cache
                .waiters
                .entry(key.clone())
                .or_default()
                .insert(editor_weak);
            dropped
        });
        for image in evicted {
            cx.drop_image(image, None);
        }

        let svg_renderer = cx.svg_renderer();
        let task_key = key.clone();
        let task = cx.spawn(async move |_, cx| {
            let render_key = key.clone();
            let mut result = Some(
                cx.background_executor()
                    .spawn(async move {
                        let svg = render_math_svg_with_color(
                            &render_key.latex,
                            render_key.display,
                            &render_key.hex_color,
                        )
                        .map_err(|err| format!("{err:?}"))?;
                        let parsed = svg_renderer
                            .parse_svg_without_external_images(svg.as_bytes())
                            .map_err(|err| format!("{err}"))?;
                        let image = svg_renderer
                            .render_parsed(&parsed, 1.0)
                            .map_err(|err| format!("{err}"))?;
                        let device = image.size(0);
                        let logical_size = size(
                            px(device.width.0 as f32 / SMOOTH_SVG_SCALE_FACTOR),
                            px(device.height.0 as f32 / SMOOTH_SVG_SCALE_FACTOR),
                        );
                        Ok::<_, String>((image, logical_size))
                    })
                    .await,
            );

            let _ = cx.update(|cx| {
                let Some(result) = result.take() else {
                    return;
                };
                let (waiters, old_image) = cx.update_global::<Self, _>(|cache, _| {
                    if cache.generation != generation {
                        return (HashSet::default(), result.ok().map(|(image, _)| image));
                    }
                    cache.tasks.remove(&key);
                    let waiters = cache.waiters.remove(&key).unwrap_or_default();
                    let old_image = match result {
                        Ok((image, logical_size)) => {
                            match cache.entries.insert(
                                key.clone(),
                                MathCacheState::Ready {
                                    image,
                                    logical_size,
                                },
                            ) {
                                Some(MathCacheState::Ready { image: old, .. }) => Some(old),
                                _ => None,
                            }
                        }
                        Err(err) => {
                            cache
                                .entries
                                .insert(key.clone(), MathCacheState::Failed(err));
                            None
                        }
                    };
                    (waiters, old_image)
                });
                if let Some(old) = old_image {
                    cx.drop_image(old, None);
                }
                for waiter in waiters {
                    let _ = waiter.update(cx, |editor, cx| {
                        editor.flush_markdown_reveal(cx);
                        cx.notify();
                    });
                }
            });
        });
        cx.update_global::<Self, ()>(|cache, _| {
            cache.tasks.insert(task_key, task);
        });
        MathCacheState::Pending
    }
}

pub(crate) fn editor_text_hex_color(cx: &App) -> String {
    let rgba = cx.theme().colors().editor_foreground.to_rgb();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

pub(crate) fn render_math_image(
    image: Arc<RenderImage>,
    logical_size: Size<Pixels>,
    target_height: Option<Pixels>,
) -> gpui::Img {
    let display_size = match target_height {
        Some(max_h) if logical_size.height > px(0.0) => {
            let scale = (max_h / logical_size.height).min(1.35);
            size(logical_size.width * scale, logical_size.height * scale)
        }
        _ => logical_size,
    };
    img(ImageSource::Render(image))
        .w(display_size.width)
        .h(display_size.height)
}

impl Editor {
    pub(crate) fn math_state_for(
        &mut self,
        latex: &str,
        display: bool,
        cx: &mut Context<Self>,
    ) -> MathCacheState {
        let hex = editor_text_hex_color(cx);
        MathSvgCache::get_or_request_global(latex, display, &hex, cx)
    }
}
