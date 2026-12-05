use std::fmt::Write as _;

// Arm weights in north, east, south, west order, indexed by U+2500.
// Zero is absent, 1 is light, 2 is heavy, and 3 is double.
const BOX_ARMS: [[u8; 4]; 128] = [
    [0, 1, 0, 1], // ─
    [0, 2, 0, 2], // ━
    [1, 0, 1, 0], // │
    [2, 0, 2, 0], // ┃
    [0, 0, 0, 0], // ┄
    [0, 0, 0, 0], // ┅
    [0, 0, 0, 0], // ┆
    [0, 0, 0, 0], // ┇
    [0, 0, 0, 0], // ┈
    [0, 0, 0, 0], // ┉
    [0, 0, 0, 0], // ┊
    [0, 0, 0, 0], // ┋
    [0, 1, 1, 0], // ┌
    [0, 2, 1, 0], // ┍
    [0, 1, 2, 0], // ┎
    [0, 2, 2, 0], // ┏
    [0, 0, 1, 1], // ┐
    [0, 0, 1, 2], // ┑
    [0, 0, 2, 1], // ┒
    [0, 0, 2, 2], // ┓
    [1, 1, 0, 0], // └
    [1, 2, 0, 0], // ┕
    [2, 1, 0, 0], // ┖
    [2, 2, 0, 0], // ┗
    [1, 0, 0, 1], // ┘
    [1, 0, 0, 2], // ┙
    [2, 0, 0, 1], // ┚
    [2, 0, 0, 2], // ┛
    [1, 1, 1, 0], // ├
    [1, 2, 1, 0], // ┝
    [2, 1, 1, 0], // ┞
    [1, 1, 2, 0], // ┟
    [2, 1, 2, 0], // ┠
    [2, 2, 1, 0], // ┡
    [1, 2, 2, 0], // ┢
    [2, 2, 2, 0], // ┣
    [1, 0, 1, 1], // ┤
    [1, 0, 1, 2], // ┥
    [2, 0, 1, 1], // ┦
    [1, 0, 2, 1], // ┧
    [2, 0, 2, 1], // ┨
    [2, 0, 1, 2], // ┩
    [1, 0, 2, 2], // ┪
    [2, 0, 2, 2], // ┫
    [0, 1, 1, 1], // ┬
    [0, 1, 1, 2], // ┭
    [0, 2, 1, 1], // ┮
    [0, 2, 1, 2], // ┯
    [0, 1, 2, 1], // ┰
    [0, 1, 2, 2], // ┱
    [0, 2, 2, 1], // ┲
    [0, 2, 2, 2], // ┳
    [1, 1, 0, 1], // ┴
    [1, 1, 0, 2], // ┵
    [1, 2, 0, 1], // ┶
    [1, 2, 0, 2], // ┷
    [2, 1, 0, 1], // ┸
    [2, 1, 0, 2], // ┹
    [2, 2, 0, 1], // ┺
    [2, 2, 0, 2], // ┻
    [1, 1, 1, 1], // ┼
    [1, 1, 1, 2], // ┽
    [1, 2, 1, 1], // ┾
    [1, 2, 1, 2], // ┿
    [2, 1, 1, 1], // ╀
    [1, 1, 2, 1], // ╁
    [2, 1, 2, 1], // ╂
    [2, 1, 1, 2], // ╃
    [2, 2, 1, 1], // ╄
    [1, 1, 2, 2], // ╅
    [1, 2, 2, 1], // ╆
    [2, 2, 1, 2], // ╇
    [1, 2, 2, 2], // ╈
    [2, 1, 2, 2], // ╉
    [2, 2, 2, 1], // ╊
    [2, 2, 2, 2], // ╋
    [0, 0, 0, 0], // ╌
    [0, 0, 0, 0], // ╍
    [0, 0, 0, 0], // ╎
    [0, 0, 0, 0], // ╏
    [0, 3, 0, 3], // ═
    [3, 0, 3, 0], // ║
    [0, 3, 1, 0], // ╒
    [0, 1, 3, 0], // ╓
    [0, 3, 3, 0], // ╔
    [0, 0, 1, 3], // ╕
    [0, 0, 3, 1], // ╖
    [0, 0, 3, 3], // ╗
    [1, 3, 0, 0], // ╘
    [3, 1, 0, 0], // ╙
    [3, 3, 0, 0], // ╚
    [1, 0, 0, 3], // ╛
    [3, 0, 0, 1], // ╜
    [3, 0, 0, 3], // ╝
    [1, 3, 1, 0], // ╞
    [3, 1, 3, 0], // ╟
    [3, 3, 3, 0], // ╠
    [1, 0, 1, 3], // ╡
    [3, 0, 3, 1], // ╢
    [3, 0, 3, 3], // ╣
    [0, 3, 1, 3], // ╤
    [0, 1, 3, 1], // ╥
    [0, 3, 3, 3], // ╦
    [1, 3, 0, 3], // ╧
    [3, 1, 0, 1], // ╨
    [3, 3, 0, 3], // ╩
    [1, 3, 1, 3], // ╪
    [3, 1, 3, 1], // ╫
    [3, 3, 3, 3], // ╬
    [0, 0, 0, 0], // ╭
    [0, 0, 0, 0], // ╮
    [0, 0, 0, 0], // ╯
    [0, 0, 0, 0], // ╰
    [0, 0, 0, 0], // ╱
    [0, 0, 0, 0], // ╲
    [0, 0, 0, 0], // ╳
    [0, 0, 0, 1], // ╴
    [1, 0, 0, 0], // ╵
    [0, 1, 0, 0], // ╶
    [0, 0, 1, 0], // ╷
    [0, 0, 0, 2], // ╸
    [2, 0, 0, 0], // ╹
    [0, 2, 0, 0], // ╺
    [0, 0, 2, 0], // ╻
    [0, 2, 0, 1], // ╼
    [1, 0, 2, 0], // ╽
    [0, 1, 0, 2], // ╾
    [2, 0, 1, 0], // ╿
];

pub(super) fn draw(output: &mut String, glyph: &str, x: usize, y: usize, width: usize, height: usize, fill: &str) -> bool {
    let mut chars = glyph.chars();
    let Some(ch) = chars.next() else { return false };
    if chars.next().is_some() || !matches!(ch, '\u{2500}'..='\u{259f}') {
        return false;
    }
    let (w, h) = (width as f32, height as f32);
    let _ = write!(output, "<g transform=\"translate({x} {y})\" fill=\"{fill}\">");
    match ch {
        '\u{2500}'..='\u{257f}' => draw_box(output, ch, w, h, fill),
        _ => draw_block(output, ch, w, h),
    }
    output.push_str("</g>");
    true
}

fn draw_block(out: &mut String, ch: char, w: f32, h: f32) {
    match ch {
        '▀' => rect(out, 0.0, 0.0, w, h / 2.0),
        '\u{2581}'..='\u{2588}' => {
            let fraction = (u32::from(ch) - 0x2580) as f32 / 8.0;
            rect(out, 0.0, h * (1.0 - fraction), w, h * fraction);
        }
        '\u{2589}'..='\u{258f}' => {
            let fraction = (0x2590 - u32::from(ch)) as f32 / 8.0;
            rect(out, 0.0, 0.0, w * fraction, h);
        }
        '▐' => rect(out, w / 2.0, 0.0, w / 2.0, h),
        '▔' => rect(out, 0.0, 0.0, w, h / 8.0),
        '▕' => rect(out, w * 7.0 / 8.0, 0.0, w / 8.0, h),
        '░' | '▒' | '▓' => {
            let opacity = (u32::from(ch) - 0x2590) as f32 / 4.0;
            let _ = write!(out, "<rect width=\"{w}\" height=\"{h}\" opacity=\"{opacity}\"/>");
        }
        _ => {
            let quadrants = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][(u32::from(ch) - 0x2596) as usize];
            for (index, (x, y)) in [(0.0, 0.0), (w / 2.0, 0.0), (0.0, h / 2.0), (w / 2.0, h / 2.0)].into_iter().enumerate() {
                if quadrants & (1 << index) != 0 {
                    rect(out, x, y, w / 2.0, h / 2.0);
                }
            }
        }
    }
}

fn draw_box(out: &mut String, ch: char, w: f32, h: f32, fill: &str) {
    let (cx, cy) = ((w / 2.0).floor() + 0.5, (h / 2.0).floor() + 0.5);
    let (x, y) = match ch {
        '╭' => (w, h),
        '╮' => (0.0, h),
        '╯' => (0.0, 0.0),
        '╰' => (w, 0.0),
        '╱' | '╲' | '╳' => {
            let path = match ch {
                '╱' => format!("M{w} 0L0 {h}"),
                '╲' => format!("M0 0L{w} {h}"),
                _ => format!("M{w} 0L0 {h}M0 0L{w} {h}"),
            };
            let _ = write!(out, "<path stroke=\"{fill}\" d=\"{path}\"/>");
            return;
        }
        '╔' | '╗' | '╚' | '╝' => {
            let (end_x, end_y) = match ch {
                '╔' => (w, h),
                '╗' => (0.0, h),
                '╚' => (w, 0.0),
                _ => (0.0, 0.0),
            };
            for offset in [-1.0, 1.0] {
                let x = cx + if end_x == 0.0 { -offset } else { offset };
                let y = cy + if end_y == 0.0 { -offset } else { offset };
                let _ = write!(out, "<path d=\"M{x} {end_y}V{y}H{end_x}\" fill=\"none\" stroke=\"{fill}\"/>");
            }
            return;
        }
        '\u{2504}'..='\u{250b}' | '\u{254c}'..='\u{254f}' => {
            let code = u32::from(ch);
            let count = if code < 0x2508 {
                3
            } else if code < 0x254c {
                4
            } else {
                2
            };
            let thickness = (code % 2 + 1) as f32;
            let vertical = code & 2 != 0;
            let step = if vertical { h } else { w } / count as f32;
            for i in 0..count {
                let start = step * (i as f32 + 0.15);
                if vertical {
                    rect(out, cx - thickness / 2.0, start, thickness, step * 0.7);
                } else {
                    rect(out, start, cy - thickness / 2.0, step * 0.7, thickness);
                }
            }
            return;
        }
        _ => {
            let arms = BOX_ARMS[(u32::from(ch) - 0x2500) as usize];
            arms_rects(out, arms, w, h, cx, cy);
            return;
        }
    };
    let r = 3.0_f32.min(cx.min(w - cx)).min(cy.min(h - cy));
    let dx = if x == 0.0 { -r } else { r };
    let dy = if y == 0.0 { -r } else { r };
    let _ = write!(out, "<path d=\"M{cx} {y}V{}Q{cx} {cy} {} {cy}H{x}\" fill=\"none\" stroke=\"{fill}\"/>", cy + dy, cx + dx);
}

fn arms_rects(out: &mut String, arms: [u8; 4], w: f32, h: f32, cx: f32, cy: f32) {
    let [north, east, south, west] = arms;
    if north == south && matches!(north, 1 | 2) && east == 0 && west == 0 {
        let width = f32::from(north);
        rect(out, cx - width / 2.0, 0.0, width, h);
        return;
    }
    if east == west && matches!(east, 1 | 2) && north == 0 && south == 0 {
        let height = f32::from(east);
        rect(out, 0.0, cy - height / 2.0, w, height);
        return;
    }

    let extent = |a: u8, b: u8| match a.max(b) {
        0 => 0.0,
        1 => 0.5,
        2 => 1.0,
        _ => 1.5,
    };
    for (index, weight) in arms.into_iter().enumerate().filter(|(_, weight)| *weight != 0) {
        let offsets: &[f32] = if weight == 3 { &[-1.0, 1.0] } else { &[0.0] };
        let size = if weight == 2 { 2.0 } else { 1.0 };
        let cross = if index % 2 == 0 { extent(east, west) } else { extent(north, south) };
        for &offset in offsets {
            let (mid_x, mid_y) = (cx + offset - size / 2.0, cy + offset - size / 2.0);
            match index {
                0 => rect(out, mid_x, 0.0, size, cy + cross),
                1 => rect(out, cx - cross, mid_y, w - cx + cross, size),
                2 => rect(out, mid_x, cy - cross, size, h - cy + cross),
                _ => rect(out, 0.0, mid_y, cx + cross, size),
            }
        }
    }
}

fn rect(out: &mut String, x: f32, y: f32, width: f32, height: f32) {
    let _ = write!(out, "<rect x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\"/>");
}
