use octara::prelude::*;

pub const WORKSPACE: &str = "# Workspace

> [!TIP]
> Type @ to reference a file. Ctrl+F searches the transcript.

## Review

| 文件 | Status |
| --- | --- |
| 布局 | Reviewed |
| 输入 | Ready |

![Frame activity](octara-demo:activity)

### Layout

```rust
let viewport = terminal.viewport();
host.paint(viewport);
```

```diff
@@ -1 +1 @@
- scroll using pixels
+ scroll using cells
```
";

pub struct WorkspaceMedia;

impl MediaResolver for WorkspaceMedia {
    fn resolve(&self, uri: &str) -> Option<ImageSource> {
        if uri != "octara-demo:activity" {
            return None;
        }
        const COLORS: [[u8; 3]; 5] = [[34, 43, 60], [48, 62, 88], [55, 94, 111], [104, 145, 127], [156, 179, 129]];
        let (width, height) = (36, 10);
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let level = ((x / 6) + (y / 2 + x % 4) % 3).min(COLORS.len() - 1);
                let [r, g, b] = COLORS[level];
                pixels.extend([r, g, b, 255]);
            }
        }
        Some(ImageSource::Pixels(Image::rgba(width as u32, height as u32, pixels)))
    }
}
