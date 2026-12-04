// The scrollport keeps its background and chrome. Its visible content receives the feather.
const scrollports = new WeakMap();
const owners = new WeakMap();

function clear(port, child) {
    if (owners.get(child) !== port) return;
    owners.delete(child);
    child.style.removeProperty("mask-image");
    child.style.removeProperty("mask-composite");
}

function apply(port, state) {
    const maximumX = port.scrollWidth - port.clientWidth;
    const maximumY = port.scrollHeight - port.clientHeight;
    const nativeRTL = getComputedStyle(port).direction === "rtl";
    const leftward = (nativeRTL ? maximumX : 0) + port.scrollLeft;
    const starts = [
        state.y && port.scrollTop > 0 && (state.edges & 1),
        state.x && leftward > 0 && (state.edges & (state.rtl ? 8 : 4)),
    ];
    const ends = [
        state.y && port.scrollTop < maximumY && (state.edges & 2),
        state.x && leftward < maximumX && (state.edges & (state.rtl ? 4 : 8)),
    ];
    const children = new Set(Array.from(port.children).filter(child => child instanceof HTMLElement));
    for (const child of state.children) {
        if (!children.has(child)) clear(port, child);
    }
    state.children = children;

    const rect = port.getBoundingClientRect();
    // The scrollport metrics are layout pixels. Convert the client box to the screen,
    // then map each clip edge and feather width into the masked child's CSS pixels.
    const portScale = [rect.height / port.offsetHeight, rect.width / port.offsetWidth];
    const extent = [port.clientHeight, port.clientWidth];
    const limits = [rect.top + port.clientTop * portScale[0], rect.left + port.clientLeft * portScale[1]];
    const directions = ["bottom", "right"];
    for (const child of children) {
        const bounds = child.getBoundingClientRect();
        const layoutSize = [child.offsetHeight, child.offsetWidth];
        const screenSize = [bounds.height, bounds.width];
        const origins = [bounds.top, bounds.left];
        const masks = [];
        for (let axis = 0; axis < 2; ++axis) {
            if ((!starts[axis] && !ends[axis]) || !layoutSize[axis] || !screenSize[axis] || !Number.isFinite(portScale[axis])) continue;
            const childScale = screenSize[axis] / layoutSize[axis];
            const ratio = portScale[axis] / childScale;
            const fade = Math.min(12, extent[axis] / 2) * ratio;
            const near = (limits[axis] - origins[axis]) / childScale;
            const far = near + extent[axis] * ratio;
            const featherStart = starts[axis] && near + fade > 0 && layoutSize[axis] > near;
            const featherEnd = ends[axis] && layoutSize[axis] > far - fade && far > 0;
            if (!featherStart && !featherEnd) continue;
            const stops = [
                featherStart && `transparent ${near}px, black ${near + fade}px`,
                featherEnd && `black ${far - fade}px, transparent ${far}px`,
            ].filter(Boolean);
            masks.push(`linear-gradient(to ${directions[axis]}, ${stops.join(", ")})`);
        }
        if (masks.length) {
            owners.set(child, port);
            child.style.setProperty("mask-image", masks.join(", "));
            child.style.setProperty("mask-composite", "intersect");
        } else {
            clear(port, child);
        }
    }
}

export function octara_scroll_edges(port, edges, x, y, rtl) {
    let state = scrollports.get(port);
    if (!edges || (!x && !y)) {
        if (state) {
            port.removeEventListener("scroll", state.scroll);
            for (const child of state.children) clear(port, child);
            scrollports.delete(port);
        }
        return;
    }
    if (!state) {
        state = { children: new Set(), scroll: () => apply(port, state) };
        scrollports.set(port, state);
        port.addEventListener("scroll", state.scroll, { passive: true });
    }
    Object.assign(state, { edges, x, y, rtl });
    apply(port, state);
}
