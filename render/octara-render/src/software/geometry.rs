use crate::frame::{
    CLIP_FEATHER_BOTTOM, CLIP_FEATHER_LEFT, CLIP_FEATHER_RIGHT, CLIP_FEATHER_TOP, CLIP_FEATHER_WIDTH, CLIP_ROOT, CLIP_X_ONLY, CLIP_Y_ONLY,
    FrameStreams, Transform2D,
};

pub(super) type Point = [f64; 2];
pub(super) type Rect = [f64; 4];

const OFFSETS: [f64; 4] = [0.125, 0.375, 0.625, 0.875];
pub(super) const SAMPLE_WEIGHT: f32 = 1.0 / 16.0;

pub(super) fn samples(x: u32, y: u32, scale: f64) -> impl Iterator<Item = Point> {
    OFFSETS.into_iter().flat_map(move |dy| OFFSETS.into_iter().map(move |dx| [(f64::from(x) + dx) / scale, (f64::from(y) + dy) / scale]))
}

pub(super) fn contains([x0, y0, x1, y1]: Rect, [x, y]: Point) -> bool {
    x >= x0 && x < x1 && y >= y0 && y < y1
}

pub(super) fn rounded_contains(rect: Rect, radii: Rect, point: Point) -> bool {
    if !contains(rect, point) {
        return false;
    }
    let [x0, y0, x1, y1] = rect;
    let half = [(x1 - x0) * 0.5, (y1 - y0) * 0.5];
    let x = point[0] - x0 - half[0];
    let y = point[1] - y0 - half[1];
    let corner = match (y < 0.0, x < 0.0) {
        (true, true) => 0,
        (true, false) => 1,
        (false, false) => 2,
        (false, true) => 3,
    };
    let radius = radii[corner].clamp(0.0, half[0].min(half[1]));
    let dx = (x.abs() - half[0] + radius).max(0.0);
    let dy = (y.abs() - half[1] + radius).max(0.0);
    dx * dx + dy * dy <= radius * radius
}

#[derive(Clone, Copy)]
pub(super) struct Affine {
    matrix: [f64; 6],
    inverse: [f64; 4],
}

impl Affine {
    fn new(transform: Transform2D) -> Option<Self> {
        if !transform.is_invertible() {
            return None;
        }
        let matrix = transform.m.map(f64::from);
        let [xx, yx, xy, yy, _, _] = matrix;
        let determinant = xx * yy - xy * yx;
        Some(Self { matrix, inverse: [yy, -yx, -xy, xx].map(|value| value / determinant) })
    }

    pub(super) fn to_local(self, point: Point) -> Point {
        let [x, y] = [point[0] - self.matrix[4], point[1] - self.matrix[5]];
        let [xx, yx, xy, yy] = self.inverse;
        [xx * x + xy * y, yx * x + yy * y]
    }

    pub(super) fn local_pixel_extent(self, scale: f64) -> Point {
        let [xx, yx, xy, yy] = self.inverse;
        [(xx.abs() + xy.abs()) / scale, (yx.abs() + yy.abs()) / scale]
    }

    pub(super) fn project(self, [x0, y0, x1, y1]: Rect) -> Rect {
        let [xx, yx, xy, yy, tx, ty] = self.matrix;
        [[x0, y0], [x1, y0], [x0, y1], [x1, y1]].into_iter().fold(
            [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
            |[lo_x, lo_y, hi_x, hi_y], [x, y]| {
                let x_out = xx * x + xy * y + tx;
                let y_out = yx * x + yy * y + ty;
                [lo_x.min(x_out), lo_y.min(y_out), hi_x.max(x_out), hi_y.max(y_out)]
            },
        )
    }
}

pub(super) struct Geometry<'a> {
    streams: FrameStreams<'a>,
    transforms: Vec<Option<Affine>>,
    pub(super) scale: f64,
}

impl<'a> Geometry<'a> {
    pub(super) fn new(streams: FrameStreams<'a>, scale: f32) -> Self {
        Self { streams, scale: f64::from(scale), transforms: streams.transforms.iter().copied().map(Affine::new).collect() }
    }

    pub(super) fn transform(&self, id: u32) -> Option<Affine> {
        self.transforms[id as usize]
    }

    pub(super) fn clip_coverage(&self, mut id: u32, stop: u32, point: Point) -> f32 {
        let mut coverage = 1.0_f32;
        while id != CLIP_ROOT && id != stop {
            let node = self.streams.clip_nodes[id as usize];
            let Some(transform) = self.transform(node.transform_id) else { return 0.0 };
            let shape = self.streams.clip_shapes[node.shape_id as usize];
            let local = transform.to_local(point);
            let rect = shape.rect.map(f64::from);
            let covered = if node.flags & CLIP_X_ONLY != 0 {
                local[0] >= rect[0] && local[0] < rect[2]
            } else if node.flags & CLIP_Y_ONLY != 0 {
                local[1] >= rect[1] && local[1] < rect[3]
            } else {
                rounded_contains(rect, shape.radii.map(f64::from), local)
            };
            if !covered {
                return 0.0;
            }
            if node.flags >= CLIP_FEATHER_TOP {
                for (flag, distance) in [
                    (CLIP_FEATHER_TOP, local[1] - rect[1]),
                    (CLIP_FEATHER_BOTTOM, rect[3] - local[1]),
                    (CLIP_FEATHER_LEFT, local[0] - rect[0]),
                    (CLIP_FEATHER_RIGHT, rect[2] - local[0]),
                ] {
                    if node.flags & flag != 0 {
                        let t = (distance / f64::from(CLIP_FEATHER_WIDTH)).clamp(0.0, 1.0) as f32;
                        coverage = coverage.min(t * t * (3.0 - 2.0 * t));
                    }
                }
            }
            id = node.parent_id;
        }
        coverage
    }
}

#[derive(Clone, Copy)]
pub(super) struct Region {
    pub(super) left: u32,
    pub(super) top: u32,
    pub(super) right: u32,
    pub(super) bottom: u32,
}

impl Region {
    pub(super) fn within(self, rect: Rect, scale: f64) -> Self {
        let [x0, y0, x1, y1] = rect.map(|coordinate| coordinate * scale);
        let left = x0.floor().clamp(f64::from(self.left), f64::from(self.right)) as u32;
        let top = y0.floor().clamp(f64::from(self.top), f64::from(self.bottom)) as u32;
        let right = x1.ceil().clamp(f64::from(left), f64::from(self.right)) as u32;
        let bottom = y1.ceil().clamp(f64::from(top), f64::from(self.bottom)) as u32;
        Self { left, top, right, bottom }
    }

    pub(super) fn width(self) -> u32 {
        self.right - self.left
    }

    pub(super) fn height(self) -> u32 {
        self.bottom - self.top
    }

    pub(super) fn pixel(self, x: u32, y: u32) -> usize {
        (y - self.top) as usize * self.width() as usize + (x - self.left) as usize
    }
}
