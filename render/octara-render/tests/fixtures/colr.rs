//! Synthetic COLR and CPAL tables using the bundled outline fixture.

pub const BASE: u16 = 351;
const OUTLINES: &[u8] = include_bytes!("../../fonts/NotoSansSC-Regular-subset.ttf");

pub fn v0() -> Vec<u8> {
    let mut color = Vec::new();
    word(&mut color, 0);
    word(&mut color, 1);
    long(&mut color, 14);
    long(&mut color, 20);
    word(&mut color, 2);
    word(&mut color, BASE);
    word(&mut color, 0);
    word(&mut color, 2);
    word(&mut color, BASE + 1);
    word(&mut color, 0);
    word(&mut color, BASE);
    word(&mut color, 0xffff);
    font(&color)
}

pub fn v1(format: u8, extend: u8) -> Vec<u8> {
    let mut paint = Vec::new();
    paint.extend_from_slice(&[10, 0, 0, 6]);
    word(&mut paint, BASE);
    paint.extend_from_slice(&[format, 0, 0, if format == 8 { 12 } else { 16 }]);
    match format {
        4 => {
            for v in [0, 0, 900, 0, 0, 900] {
                word(&mut paint, v);
            }
        }
        6 => {
            for v in [450, 450, 0, 450, 450, 500] {
                word(&mut paint, v);
            }
        }
        8 => {
            for v in [450, 450, 0, 0x4000] {
                word(&mut paint, v);
            }
        }
        _ => panic!("unexpected gradient mode"),
    }
    paint.push(extend);
    word(&mut paint, 2);
    for (stop, palette) in [(0, 0), (0x4000, 0xffff)] {
        word(&mut paint, stop);
        word(&mut paint, palette);
        word(&mut paint, 0x4000);
    }
    v1_graph(&paint)
}

pub fn deep_v1() -> Vec<u8> {
    let mut paint = Vec::new();
    for _ in 0..70 {
        paint.extend_from_slice(&[14, 0, 0, 8, 0, 1, 0, 1]);
    }
    paint.extend_from_slice(&[2, 0, 0, 0x40, 0]);
    v1_graph(&paint)
}

fn v1_graph(paint: &[u8]) -> Vec<u8> {
    let mut color = Vec::new();
    word(&mut color, 1);
    color.extend_from_slice(&[0; 12]);
    long(&mut color, 34);
    color.extend_from_slice(&[0; 16]);
    long(&mut color, 1);
    word(&mut color, BASE);
    long(&mut color, 10);
    color.extend_from_slice(paint);
    font(&color)
}

fn font(colr: &[u8]) -> Vec<u8> {
    let mut cpal = Vec::new();
    for v in [0, 1, 1, 1] {
        word(&mut cpal, v);
    }
    long(&mut cpal, 14);
    word(&mut cpal, 0);
    cpal.extend_from_slice(&[16, 40, 240, 255]);

    let table_count = u16::from_be_bytes(OUTLINES[4..6].try_into().unwrap()) as usize;
    let old_data = 12 + table_count * 16;
    let mut tables: Vec<[u8; 16]> = OUTLINES[12..old_data]
        .as_chunks::<16>()
        .0
        .iter()
        .map(|&record| {
            let mut record = record;
            let offset = u32::from_be_bytes(record[8..12].try_into().unwrap());
            record[8..12].copy_from_slice(&(offset + 32).to_be_bytes());
            record
        })
        .collect();
    let mut data = OUTLINES[old_data..].to_vec();
    for (tag, table) in [(b"COLR", colr), (b"CPAL", cpal.as_slice())] {
        data.resize(data.len().next_multiple_of(4), 0);
        let mut record = [0; 16];
        record[..4].copy_from_slice(tag);
        record[8..12].copy_from_slice(&((old_data + 32 + data.len()) as u32).to_be_bytes());
        record[12..].copy_from_slice(&(table.len() as u32).to_be_bytes());
        data.extend_from_slice(table);
        tables.push(record);
    }
    tables.sort_unstable_by_key(|record| record[..4].try_into().unwrap_or([0; 4]));
    let mut font = OUTLINES[..12].to_vec();
    font[4..6].copy_from_slice(&((table_count + 2) as u16).to_be_bytes());
    for record in tables {
        font.extend_from_slice(&record);
    }
    font.extend_from_slice(&data);
    font
}

fn word(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

fn long(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

pub fn composite(mode: u8) -> Vec<u8> {
    let mut source = vec![14, 0, 0, 8, 0, 160, 0, 80];
    source.extend_from_slice(&[10, 0, 0, 6]);
    word(&mut source, BASE);
    source.extend_from_slice(&[2, 0, 0, 0x40, 0]);
    let mut backdrop = vec![10, 0, 0, 6];
    word(&mut backdrop, BASE);
    backdrop.extend_from_slice(&[2, 0, 0, 0x40, 0]);
    let mut graph = vec![32, 0, 0, 8, mode, 0, 0, (8 + source.len()) as u8];
    graph.extend_from_slice(&source);
    graph.extend_from_slice(&backdrop);
    v1_graph(&graph)
}
