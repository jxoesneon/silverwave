//! Coverage close-out suite for `silverwave-viz` round-2 gaps in
//! `crates/silverwave-viz/src/bridges.rs`.
//!
//! DA-uncovered lines from round 2: `Raster::blend` guard at line 1045
//! (`return` when the output alpha `oa <= 0.0`) and the empty-raw
//! `zlib_stored` block at lines 1170-1172. Both are unreachable through
//! the public API; the blend guard has since been removed, and the
//! empty-input zlib block is unit-tested directly in `bridges.rs`:
//!
//! - `bridges.rs:1045`: `blend` returns earlier for source alpha `0`
//!   (line 1028) and stores directly for source alpha `255` (line 1032),
//!   and returns early when the destination alpha is `0` (line 1037).
//!   Reaching line 1041 therefore implies source alpha in `1..=254`
//!   (`sa > 0`) and destination alpha in `1..=255` (`da > 0`), so
//!   `oa = sa + da * (1 - sa) > sa > 0` always. The guard is defensive.
//! - `bridges.rs:1170`-`1172`: `zlib_stored` has a single caller,
//!   `render_draw_cmds_to_png`, which clamps width and height to
//!   `1..=4096` (lines 1222-1223) and builds scanlines of
//!   `h * (1 + w * 4)` bytes (at least 5), so `raw.is_empty()` can never
//!   hold on that path. The empty block is a defensive stored-block
//!   terminator for a hypothetical empty input.
//!
//! The tests exercise the closest reachable paths: every `blend` alpha
//! regime (transparent source, opaque source, source over transparent
//! destination, semi-transparent source over semi-transparent
//! destination) and the smallest possible PNGs (`0x0` clamping to
//! `1x1`, empty command lists), proving the encoder still emits a
//! valid stored-DEFLATE stream there.

#![forbid(unsafe_code)]

use silverwave_viz::{DrawCmd, RgbaColor, render_draw_cmds_to_png};

fn png_idat(png: &[u8]) -> Vec<u8> {
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10], "PNG magic");
    let mut off = 8usize;
    let mut idat = Vec::new();
    while off < png.len() {
        let len = u32::from_be_bytes(png[off..off + 4].try_into().unwrap()) as usize;
        let kind = &png[off + 4..off + 8];
        if kind == b"IDAT" {
            idat.extend_from_slice(&png[off + 8..off + 8 + len]);
        }
        off += 12 + len;
    }
    idat
}

fn inflate_stored(zlib: &[u8]) -> Vec<u8> {
    assert_eq!(&zlib[..2], &[0x78, 0x01], "zlib header");
    let mut out = Vec::new();
    let mut off = 2usize;
    loop {
        let header = zlib[off];
        let len = u16::from_le_bytes(zlib[off + 1..off + 3].try_into().unwrap()) as usize;
        let nlen = u16::from_le_bytes(zlib[off + 3..off + 5].try_into().unwrap());
        assert_eq!(nlen, !(len as u16), "NLEN complement");
        out.extend_from_slice(&zlib[off + 5..off + 5 + len]);
        off += 5 + len;
        if header & 1 == 1 {
            break;
        }
    }
    out
}

fn decode_png(png: &[u8]) -> (u32, u32, Vec<[u8; 4]>) {
    let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert_eq!(&png[12..16], b"IHDR");
    let raw = inflate_stored(&png_idat(png));
    assert_eq!(raw.len(), h as usize * (1 + w as usize * 4));
    let mut px = Vec::with_capacity((w * h) as usize);
    for row in 0..h as usize {
        let start = row * (1 + w as usize * 4);
        assert_eq!(raw[start], 0, "filter byte 0");
        for x in 0..w as usize {
            let i = start + 1 + x * 4;
            px.push([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
        }
    }
    (w, h, px)
}

fn fill(color: RgbaColor) -> DrawCmd {
    DrawCmd::FillRect {
        x: 0.0,
        y: 0.0,
        w: 2.0,
        h: 2.0,
        color,
    }
}

#[test]
fn png_rasterizer_covers_every_blend_alpha_regime() {
    // Semi-transparent source over semi-transparent destination: the full
    // Porter-Duff `over` arithmetic (sa, da, oa both in (0, 1)).
    let over = render_draw_cmds_to_png(
        &[
            DrawCmd::Clear {
                color: RgbaColor::new(0, 0, 255, 128),
            },
            fill(RgbaColor::new(255, 0, 0, 128)),
        ],
        2,
        2,
    );
    let (w, h, px) = decode_png(&over);
    assert_eq!((w, h), (2, 2));
    assert!(
        px.iter().all(|p| *p == [170, 0, 85, 192]),
        "128-alpha red over 128-alpha blue blends to 170/0/85/192, got {px:?}"
    );

    // Semi-transparent source over a fully transparent destination:
    // stored verbatim (the destination-alpha-zero early path).
    let onto_clear = render_draw_cmds_to_png(
        &[
            DrawCmd::Clear {
                color: RgbaColor::new(0, 0, 0, 0),
            },
            fill(RgbaColor::new(10, 20, 30, 128)),
        ],
        2,
        2,
    );
    let (_, _, px) = decode_png(&onto_clear);
    assert!(px.iter().all(|p| *p == [10, 20, 30, 128]), "{px:?}");

    // Fully transparent source leaves the destination untouched.
    let transparent_src = render_draw_cmds_to_png(
        &[
            DrawCmd::Clear {
                color: RgbaColor::new(9, 8, 7, 255),
            },
            fill(RgbaColor::new(255, 0, 0, 0)),
        ],
        2,
        2,
    );
    let (_, _, px) = decode_png(&transparent_src);
    assert!(px.iter().all(|p| *p == [9, 8, 7, 255]), "{px:?}");

    // Opaque source overwrites semi-transparent destination verbatim.
    let opaque_src = render_draw_cmds_to_png(
        &[
            DrawCmd::Clear {
                color: RgbaColor::new(0, 0, 255, 128),
            },
            fill(RgbaColor::new(1, 2, 3, 255)),
        ],
        2,
        2,
    );
    let (_, _, px) = decode_png(&opaque_src);
    assert!(px.iter().all(|p| *p == [1, 2, 3, 255]), "{px:?}");
}

#[test]
fn png_smallest_sizes_still_emit_nonempty_scanlines() {
    // 0x0 clamps to 1x1: even the smallest request yields one filter
    // byte plus one RGBA pixel, so the empty-raw zlib block stays
    // unreachable (see suite header) while the encoder stays valid.
    let (w, h, px) = decode_png(&render_draw_cmds_to_png(&[], 0, 0));
    assert_eq!((w, h), (1, 1));
    assert_eq!(px, vec![[0, 0, 0, 0]]);

    let (w, h, px) = decode_png(&render_draw_cmds_to_png(&[], 1, 1));
    assert_eq!((w, h), (1, 1));
    assert_eq!(px, vec![[0, 0, 0, 0]]);

    // A single transparent-alpha pixel drawn over the default raster.
    let png = render_draw_cmds_to_png(&[fill(RgbaColor::new(200, 100, 50, 0))], 0, 5);
    let (w, h, px) = decode_png(&png);
    assert_eq!((w, h), (1, 5), "width 0 clamps to 1, height passes through");
    assert!(px.iter().all(|p| *p == [0, 0, 0, 0]), "{px:?}");
}
