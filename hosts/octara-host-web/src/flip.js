const transform = "--octara-motion-transform";
const origin = "--octara-motion-origin";

// Measure settled flex/grid border boxes, preserving the slot placement used by virtualization.
export function octara_flip_boxes(elements, out) {
    const restore = new Map();
    for (const el of elements) {
        for (let ancestor = el; ancestor && !restore.has(ancestor); ancestor = ancestor.parentElement) {
            const animated = ancestor.style.getPropertyValue(transform);
            const translated = ancestor.style.getPropertyValue("translate");
            if (animated || translated) {
                restore.set(ancestor, [animated, ancestor.style.getPropertyValue(origin), translated]);
            }
            if (animated) {
                ancestor.style.setProperty(transform, "translate3d(0,0,0)");
                ancestor.style.setProperty(origin, "0 0");
            }
            if (translated) ancestor.style.setProperty("translate", "none");
        }
    }
    try {
        for (let index = 0; index < elements.length; index += 2) {
            const el = elements[index];
            const parent = elements[index + 1];
            const box = el.getBoundingClientRect();
            const parentBox = parent.getBoundingClientRect();
            const at = index * 2;
            out[at] = box.x - parentBox.x + parent.scrollLeft;
            out[at + 1] = box.y - parentBox.y + parent.scrollTop;
            out[at + 2] = box.width;
            out[at + 3] = box.height;
        }
    } finally {
        for (const [el, [value, pivot, translated]] of restore) {
            if (value) {
                el.style.setProperty(transform, value);
                el.style.setProperty(origin, pivot);
            }
            if (translated) el.style.setProperty("translate", translated);
        }
    }
}

const periodicDocuments = new WeakMap();

function updatePeriodic(state, element, entry) {
    const running = entry.visible && !element.ownerDocument.hidden && element.isConnected;
    if (running && entry.animation.playState === "paused") entry.animation.play();
    if (!running && entry.animation.playState !== "paused") entry.animation.pause();
}

// The browser samples periods on its compositor. Paused offscreen and hidden
// entries hold their current value and request no animation frames.
export function octara_periodic(element, kind, period, start, end) {
    const document = element.ownerDocument;
    const window = document.defaultView;
    let state = periodicDocuments.get(document);
    if (!state && (!kind || !period || !window.IntersectionObserver)) return;
    if (!state) {
        const entries = new Map();
        const observer = new window.IntersectionObserver(records => {
            for (const record of records) {
                const entry = entries.get(record.target);
                if (!entry) continue;
                entry.visible = record.isIntersecting && record.intersectionRect.width > 0 && record.intersectionRect.height > 0;
                updatePeriodic(state, record.target, entry);
            }
        });
        state = { entries, observer };
        document.addEventListener("visibilitychange", () => {
            for (const [element, entry] of entries) updatePeriodic(state, element, entry);
        });
        periodicDocuments.set(document, state);
    }
    const current = state.entries.get(element);
    if (current && current.kind === kind && current.period === period && current.start === start && current.end === end) return;
    if (current) {
        current.animation.cancel();
        state.entries.delete(element);
        state.observer.unobserve(element);
    }
    if (!kind || !period || typeof element.animate !== "function") return;
    const frames = kind === 1
        ? Array.from({ length: 33 }, (_, index) => {
            const weight = (1 - Math.cos(index * Math.PI / 16)) * 0.5;
            return { opacity: Math.max(0, Math.min(1, start + (end - start) * weight)) };
        })
        : [{ rotate: "0deg" }, { rotate: "360deg" }];
    const animation = element.animate(frames, { duration: period, iterations: Infinity });
    animation.pause();
    state.entries.set(element, { animation, kind, period, start, end, visible: false });
    state.observer.observe(element);
}
