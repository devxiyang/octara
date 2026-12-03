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
