// Capture the committed box before retirement removes it from browser layout.
export function octara_exit_style(element, visibleOnly) {
    if (!element.isConnected || element.ownerDocument.hidden || typeof element.animate !== "function") return null;
    const view = element.ownerDocument.defaultView;
    const rect = element.getBoundingClientRect();
    const elementStyle = view.getComputedStyle(element);
    if (!rect.width || !rect.height || elementStyle.visibility !== "visible") return null;
    let left = 0, top = 0, right = view.innerWidth, bottom = view.innerHeight;
    let transformed = ["transform", "translate", "scale", "rotate"].some(property =>
        elementStyle.getPropertyValue(property) !== "none");
    for (let parent = element.parentElement; parent; parent = parent.parentElement) {
        const style = view.getComputedStyle(parent);
        if (Number(style.opacity) <= 0) return null;
        transformed ||= style.transform !== "none";
        if (style.overflowX === "visible" && style.overflowY === "visible") continue;
        const box = parent.getBoundingClientRect();
        if (style.overflowX !== "visible") {
            const start = box.x + parent.clientLeft;
            left = Math.max(left, start);
            right = Math.min(right, start + parent.clientWidth);
        }
        if (style.overflowY !== "visible") {
            const start = box.y + parent.clientTop;
            top = Math.max(top, start);
            bottom = Math.min(bottom, start + parent.clientHeight);
        }
    }
    if (visibleOnly && (Math.max(top, rect.top) >= Math.min(bottom, rect.bottom)
        || Math.max(left, rect.left) >= Math.min(right, rect.right))) return null;
    const frozen = `${element.style.cssText};color-scheme:${elementStyle.colorScheme};inset:auto;margin:0;box-sizing:border-box;
        min-width:0;min-height:0;max-width:none;max-height:none;pointer-events:none;transition:none;
        animation:none;translate:none;rotate:none;scale:none;transform-origin:0 0;
        transform:${matrixCSS(computedPose(element).matrix)};`;
    if (transformed) {
        // Keep the local box and let the browser retain the transform and ancestor clipping.
        const position = elementStyle.position === "fixed" ? "fixed" : "absolute";
        return `${frozen}position:${position};left:${element.offsetLeft}px;top:${element.offsetTop}px;
            width:${elementStyle.width};height:${elementStyle.height};`;
    }
    const clip = [top - rect.top, rect.right - right, rect.bottom - bottom, left - rect.left]
        .map(value => `${value}px`).join(" ");
    return `${frozen}position:fixed;left:${rect.x}px;top:${rect.y}px;width:${rect.width}px;height:${rect.height}px;
        --octara-motion-clip:inset(${clip});clip-path:var(--octara-fold-clip,var(--octara-motion-clip));`;
}

export function octara_exit_opacity(element) {
    return Number(element.ownerDocument.defaultView.getComputedStyle(element).opacity);
}

function matrixCSS(matrix) {
    return `matrix3d(${matrix.join(",")})`;
}

function computedPose(element) {
    const style = element.ownerDocument.defaultView.getComputedStyle(element);
    const numbers = value => value.split(" ").map(Number.parseFloat);
    const [x, y, z] = numbers(style.transformOrigin);
    const [dx, dy, dz] = numbers(style.translate);
    const scales = style.scale === "none" ? [1] : style.scale.split(" ").map(value =>
        Number.parseFloat(value) / (value.endsWith("%") ? 100 : 1));
    const [sx, sy = sx, sz = 1] = scales;
    const [angle] = numbers(style.rotate);
    const pivot = [x || 0, y || 0, z || 0];
    const matrix = new DOMMatrix()
        .translate(dx || 0, dy || 0, dz || 0)
        .translate(...pivot)
        .rotate(angle || 0)
        .scale(sx, sy, sz);
    const authored = style.transform === "none" ? new DOMMatrix() : new DOMMatrix(style.transform);
    const pose = matrix.multiply(authored).translate(...pivot.map(value => -value));
    const box = element.getBoundingClientRect();
    const width = element.offsetWidth;
    const height = element.offsetHeight;
    const corners = [[0, 0], [width, 0], [0, height], [width, height]].map(([x, y]) => pose.transformPoint({ x, y }));
    return {
        matrix: Array.from(pose.toFloat64Array()),
        alpha: Number(style.opacity),
        origin: [box.x - Math.min(...corners.map(point => point.x / point.w)),
                 box.y - Math.min(...corners.map(point => point.y / point.w))],
    };
}

const inlineVelocity = new WeakMap();

export function octara_record_exit_velocity(element, velocity) {
    if (velocity.length) inlineVelocity.set(element, Array.from(velocity));
    else inlineVelocity.delete(element);
}

// Seek only for the derivative sample. Restore each browser animation's current time
// before the DOM transaction can publish or roll back.
export function octara_exit_pose(element) {
    const from = computedPose(element);
    const animations = element.getAnimations().filter(animation =>
        typeof animation.currentTime === "number" && animation.playState !== "finished");
    const times = animations.map(animation => animation.currentTime);
    let future;
    try {
        animations.forEach((animation, i) => { animation.currentTime = times[i] + 1; });
        future = computedPose(element);
    } finally {
        animations.forEach((animation, i) => { animation.currentTime = times[i]; });
    }
    const inline = inlineVelocity.get(element);
    return new Float64Array([...from.matrix, ...from.matrix.map((value, i) => (future.matrix[i] - value) * 1000 + (inline?.[i] ?? 0)),
        from.alpha, (future.alpha - from.alpha) * 1000 + (inline?.[16] ?? 0), ...from.origin]);
}

export function octara_exit_start(element, opacity, poses, duration) {
    const keyframes = { opacity: Array.from(opacity) };
    const foldClip = element.style.getPropertyValue("--octara-fold-clip").trim();
    if (poses.length && (!foldClip || foldClip === "initial")) {
        keyframes.transform = keyframes.opacity.map((_, index) =>
            matrixCSS(poses.subarray(index * 16, (index + 1) * 16)));
    }
    return element.animate(keyframes, { duration, fill: "forwards" });
}

export function octara_exit_remaining(animation, element) {
    if (!animation || !element.isConnected || element.ownerDocument.hidden
        || animation.playState === "finished" || animation.playState === "idle" || !element.getClientRects().length) return 0;
    return Math.max(1, animation.effect.getComputedTiming().endTime - (animation.currentTime ?? 0));
}

export function octara_exit_cancel(animation) {
    animation?.cancel();
}
