//! Shared shaping, cache admission, and font generation ownership.

use super::*;

pub(in crate::text) struct ShapeInput<'a> {
    pub(in crate::text) text: &'a str,
    pub(in crate::text) style: ShapeStyle,
    pub(in crate::text) spans: &'a [Span],
    pub(in crate::text) attachments: &'a [InlineAttachment],
    pub(in crate::text) offset: usize,
}

struct ShapeKey {
    text: Arc<str>,
    style: ShapeStyle,
    spans: Vec<Span>,
    attachments: Vec<inline::Attachment>,
}

impl ShapeKey {
    fn matches(&self, input: &ShapeInput<'_>, attachments: &[inline::Attachment]) -> bool {
        *self.text == *input.text
            && self.style.key() == input.style.key()
            && self.spans.iter().map(Span::key).eq(input.spans.iter().map(Span::key))
            && self.attachments.iter().map(inline::Attachment::key).eq(attachments.iter().map(inline::Attachment::key))
    }

    fn bytes(&self) -> usize {
        let labels = self.attachments.iter().filter_map(|item| item.pill.as_ref()).map(|pill| ARC_HEADER + pill.label.len()).sum::<usize>();
        size_of::<CachedShape>()
            + ARC_HEADER
            + self.text.len()
            + self.spans.capacity() * size_of::<Span>()
            + self.attachments.capacity() * size_of::<inline::Attachment>()
            + labels
    }
}

pub(super) struct CachedShape {
    key: ShapeKey,
    shape: Arc<Shape>,
    used: u64,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct Entries {
    entries: FxHashMap<u64, Vec<CachedShape>>,
    age: BTreeMap<u64, u64>,
    bytes: usize,
    tick: u64,
    pressure: MemoryPressure,
}

impl Entries {
    fn get(&mut self, hash: u64, input: &ShapeInput<'_>, attachments: &[inline::Attachment]) -> Option<Arc<Shape>> {
        let hit = self.entries.get_mut(&hash)?.iter_mut().find(|entry| entry.key.matches(input, attachments))?;
        self.tick += 1;
        self.age.remove(&hit.used);
        hit.used = self.tick;
        self.age.insert(self.tick, hash);
        Some(hit.shape.clone())
    }

    fn insert(&mut self, hash: u64, key: ShapeKey, shape: Arc<Shape>, bytes: usize) -> Vec<CachedShape> {
        if bytes > PRESSURE_BUDGET.limit(self.pressure) {
            return Vec::new();
        }
        self.bytes += bytes;
        self.tick += 1;
        self.age.insert(self.tick, hash);
        self.entries.entry(hash).or_default().push(CachedShape { key, shape, used: self.tick, bytes });
        self.trim_admission(hash, bytes)
    }

    pub(super) fn resize(&mut self, hash: u64, shape: &Shape, added: usize, removed: usize) -> Vec<CachedShape> {
        let Some(bucket) = self.entries.get_mut(&hash) else {
            return Vec::new();
        };
        let Some(index) = bucket.iter().position(|entry| std::ptr::eq(entry.shape.as_ref(), shape)) else {
            return Vec::new();
        };
        let entry = &mut bucket[index];
        let bytes = entry.bytes - removed + added;
        if bytes > PRESSURE_BUDGET.limit(self.pressure) {
            // An oversized shape can still serve its current document.
            return vec![self.remove(hash, index)];
        }
        self.bytes = self.bytes - entry.bytes + bytes;
        self.tick += 1;
        self.age.remove(&entry.used);
        entry.bytes = bytes;
        entry.used = self.tick;
        self.age.insert(self.tick, hash);
        self.trim_admission(hash, bytes)
    }

    fn remove(&mut self, hash: u64, slot: usize) -> CachedShape {
        let (entry, empty) = {
            let bucket = self.entries.get_mut(&hash).expect("cached shape bucket");
            (bucket.swap_remove(slot), bucket.is_empty())
        };
        if empty {
            self.entries.remove(&hash);
        }
        self.age.remove(&entry.used);
        self.bytes -= entry.bytes;
        entry
    }

    fn oldest(&self) -> Option<(u64, usize)> {
        let (&used, &hash) = self.age.first_key_value()?;
        let slot = self.entries[&hash].iter().position(|entry| entry.used == used).expect("cached shape recency");
        Some((hash, slot))
    }

    fn trim_admission(&mut self, newest_hash: u64, newest_bytes: usize) -> Vec<CachedShape> {
        let limit = PRESSURE_BUDGET.limit(self.pressure);
        if self.bytes <= limit {
            return Vec::new();
        }
        let target = (3 * limit / 4).max(newest_bytes);
        let mut retired = Vec::new();
        for _ in 0..CacheTrim::NORMAL_STEPS {
            if self.bytes <= target {
                break;
            }
            let (hash, slot) = self.oldest().expect("shape above its budget");
            retired.push(self.remove(hash, slot));
        }
        if self.bytes > limit {
            let slot = self.entries[&newest_hash].iter().position(|entry| entry.used == self.tick).expect("latest shape");
            retired.push(self.remove(newest_hash, slot));
        }
        retired
    }
}

/// Each generation owns its cache. A job that overlaps font registration can only publish
/// to the generation it started with.
pub(super) struct ShapeCache {
    registry: Arc<FontRegistry>,
    pub(super) entries: Mutex<Entries>,
}

impl ShapeCache {
    fn new(registry: Arc<FontRegistry>) -> Self {
        Self { registry, entries: Mutex::default() }
    }
}

#[derive(Clone)]
pub(in crate::text) struct ShapeWorker(Arc<ShapeCacheOwner>);

struct ShapeCacheOwner {
    generation: RwLock<Arc<ShapeCache>>,
}

impl ManagedCache for ShapeCacheOwner {
    fn priority(&self) -> CachePriority {
        CachePriority::Shapes
    }

    fn trim(&self, trim: &mut CacheTrim<'_>) {
        let cache = self.generation.read().expect("shape generation").clone();
        let limit = PRESSURE_BUDGET.limit(trim.pressure());
        loop {
            let retired = {
                let mut entries = cache.entries.lock().expect("shape cache");
                entries.pressure = trim.pressure();
                if entries.bytes <= limit || !trim.step() {
                    return;
                }
                let (hash, slot) = entries.oldest().expect("shape above its budget");
                entries.remove(hash, slot)
            };
            trim.defer_drop(retired);
        }
    }
}

impl ShapeWorker {
    pub(in crate::text) fn new(registry: Arc<FontRegistry>) -> Self {
        Self(Arc::new(ShapeCacheOwner { generation: RwLock::new(Arc::new(ShapeCache::new(registry))) }))
    }

    pub(in crate::text) fn register(&self, coordinator: &octara_core::runtime::memory::CacheCoordinator) {
        coordinator.register(&self.0);
    }

    pub(in crate::text) fn update(&self, registry: Arc<FontRegistry>) {
        let mut current = self.0.generation.write().expect("shape generation");
        let pressure = current.entries.lock().expect("shape cache").pressure;
        let mut next = ShapeCache::new(registry);
        next.entries.get_mut().expect("new shape cache").pressure = pressure;
        let old = std::mem::replace(&mut *current, Arc::new(next));
        drop(current);
        drop(old);
    }

    pub(in crate::text) fn shaper(&self) -> Shaper {
        let cache = self.0.generation.read().expect("shape generation").clone();
        Shaper { cache, fonts: None, layouts: LayoutContext::new(), wrap_scratch: Scratch::default() }
    }
}

pub(in crate::text) struct Shaper {
    cache: Arc<ShapeCache>,
    fonts: Option<FontContext>,
    layouts: LayoutContext<u16>,
    pub(in crate::text) wrap_scratch: Scratch,
}

impl Shaper {
    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        self.cache.entries.lock().unwrap().bytes
    }

    pub(in crate::text) fn registry(&self) -> &Arc<FontRegistry> {
        &self.cache.registry
    }

    pub(in crate::text) fn plain(&mut self, text: &str, style: ShapeStyle, work: &mut TextWork) -> Arc<Shape> {
        self.shape(ShapeInput { text, style, spans: &[], attachments: &[], offset: 0 }, true, work)
    }

    pub(in crate::text) fn shape(&mut self, input: ShapeInput<'_>, share: bool, work: &mut TextWork) -> Arc<Shape> {
        let attachments: Vec<_> = input.attachments.iter().map(|item| inline::Attachment::new(item, input.offset)).collect();
        if !share {
            return Arc::new(self.build(&input, &attachments, None, work));
        }

        let hash = content_hash(&input, &attachments);
        if let Some(hit) = self.cache.entries.lock().expect("shape cache").get(hash, &input, &attachments) {
            work.shape_cache_hits += 1;
            return hit;
        }

        let key = ShapeKey { text: input.text.into(), style: input.style, spans: input.spans.to_vec(), attachments };
        let mut shape = self.build(&input, &key.attachments, Some(&key.text), work);
        let bytes = key.bytes() + shape.base_bytes();
        if bytes > CACHE_BUDGET {
            return Arc::new(shape);
        }
        shape.cache = Some((Arc::downgrade(&self.cache), hash));
        let shape = Arc::new(shape);

        let mut cache = self.cache.entries.lock().expect("shape cache");
        if let Some(hit) = cache.get(hash, &input, &key.attachments) {
            return hit;
        }
        let retired = cache.insert(hash, key, shape.clone(), bytes);
        drop(cache);
        drop(retired);
        shape
    }
}

fn content_hash(input: &ShapeInput<'_>, attachments: &[inline::Attachment]) -> u64 {
    let mut hasher = FxHasher::default();
    input.text.hash(&mut hasher);
    input.style.key().hash(&mut hasher);
    for span in input.spans {
        span.key().hash(&mut hasher);
    }
    for attachment in attachments {
        attachment.key().hash(&mut hasher);
    }
    hasher.finish()
}

impl Shaper {
    fn build(
        &mut self,
        input: &ShapeInput<'_>,
        attachments: &[inline::Attachment],
        cached_text: Option<&Arc<str>>,
        work: &mut TextWork,
    ) -> Shape {
        work.shapes_built += 1;
        let ShapeInput { style, spans, .. } = *input;
        let (shaped_text, inline) = inline::Box::project(input.text, spans, attachments, self, style, work);
        let weight = |weight: u16| {
            if self.cache.registry.bold_text { weight.saturating_add(100).min(900) } else { weight }
        };
        let language = self.cache.registry.locale.parse().ok();
        let optical_size = |size| parley::FontVariation::new(parley::setting::Tag::from_bytes(*b"opsz"), size);
        let base_axes = [optical_size(style.font_size)];
        let span_axes: Vec<_> = spans.iter().map(|span| span.size.map(|size| [optical_size(size)])).collect();
        let fonts = self.fonts.get_or_insert_with(|| self.cache.registry.context());
        // A pill label retains its fractional metrics inside the enclosing paragraph.
        let mut builder = self.layouts.ranged_builder(fonts, &shaped_text, 1.0, style.line_height.is_some());
        builder.set_base_direction(match style.direction {
            Direction::Inherit => BaseDirection::Auto,
            Direction::Ltr => BaseDirection::Ltr,
            Direction::Rtl => BaseDirection::Rtl,
        });
        builder.push_default(StyleProperty::Brush(0));
        builder.push_default(StyleProperty::FontFamily(style.family.into()));
        builder.push_default(StyleProperty::FontSize(style.font_size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(weight(style.weight)))));
        builder.push_default(StyleProperty::Locale(language));
        builder.push_default(StyleProperty::FontVariations((&base_axes).into()));
        if let Some(height) = style.line_height {
            builder.push_default(StyleProperty::LineHeight(parley::LineHeight::Absolute(height)));
        }
        if style.italic {
            builder.push_default(StyleProperty::FontStyle(parley::FontStyle::Italic));
        }
        if style.underline {
            builder.push_default(StyleProperty::Underline(true));
        }
        if style.strike {
            builder.push_default(StyleProperty::Strikethrough(true));
        }
        if style.letter_spacing != 0.0 {
            builder.push_default(StyleProperty::LetterSpacing(style.letter_spacing));
        }
        if style.tabular_nums {
            builder.push_default(StyleProperty::FontFeatures((&TABULAR_NUMS).into()));
        }
        for (span, axes) in spans.iter().zip(&span_axes) {
            if span.range.is_empty() {
                continue;
            }
            let range = inline::Box::encoded(&inline, span.range.start, true)..inline::Box::encoded(&inline, span.range.end, false);
            builder.push(StyleProperty::Brush(span.brush), range.clone());
            if let Some(family) = span.family {
                builder.push(StyleProperty::FontFamily(family.into()), range.clone());
            }
            if let Some(size) = span.size {
                builder.push(StyleProperty::FontSize(size), range.clone());
                if let Some(axes) = axes {
                    builder.push(StyleProperty::FontVariations(axes.into()), range.clone());
                }
                if let Some(height) = style.line_height {
                    let ratio = height / style.font_size.max(1.0);
                    builder.push(StyleProperty::LineHeight(parley::LineHeight::FontSizeRelative(ratio)), range.clone());
                }
            }
            if let Some(span_weight) = span.weight {
                builder.push(StyleProperty::FontWeight(FontWeight::new(f32::from(weight(span_weight)))), range.clone());
            }
            if span.italic {
                builder.push(StyleProperty::FontStyle(parley::FontStyle::Italic), range.clone());
            }
            if span.underline {
                builder.push(StyleProperty::Underline(true), range.clone());
            }
            if span.strike {
                builder.push(StyleProperty::Strikethrough(true), range);
            }
        }
        inline::Box::push(&inline, input.text, &mut builder);
        let mut layout = builder.build(&shaped_text);
        inline::Box::align(&inline, &mut layout, style.font_size, work);
        let segment_text = cached_text.filter(|_| SegmentWidths::eligible(&layout, &shaped_text, style)).cloned();
        let shaping_bytes = shaping_bytes(&layout);
        Shape { layout, inline, segment_text, segments: OnceLock::new(), shaping_bytes, widths: Mutex::default(), cache: None }
    }
}
