//! BC block decoding, for reading a texture where the title wrote it.
//!
//! The host decodes BC1-BC7 in hardware: a texture named `BC7_UNORM` is
//! handed to the card and sampled. A renderer that instead reads the
//! title's own memory has no such help - the bytes are the console's and
//! the sampling happens in a shader - so every block has to be decoded by
//! us. This is that decoder's reference: the shader mirrors these lines,
//! and the two are held against each other.
//!
//! Here so far: BC1 (15 RGB565 endpoints a block) with BC2 and BC3, which
//! reuse its colour half and add their own alpha; BC4/BC5 (one or two
//! channels); and BC7 mode 6. BC7's other seven modes need its partition
//! tables - 64 patterns for two subsets and 64 for three - and BC6H needs
//! its own plus the endpoint unquantising. Those are the bulk of the work
//! and they are why the shader side is a subsystem rather than a patch.
//! Mode 6 needs no partition table, so it is done and the rest is not: a
//! title that codes in modes 0-5 or 7 will read wrong here until those
//! tables are added.
//!
//! Every block is 4x4 texels and the texels come out in rows, x fastest:
//! `out[y * 4 + x]`.

/// One channel of a decoded texel: 8 bits, as the formats store it.
pub type Block = [[u8; 4]; 16];

/// Expands a 5:6:5 colour to 8:8:8 by replicating its high bits, which is
/// what the hardware does (so `0xFFFF` is exactly 255 and not 248).
fn unpack565(c: u16) -> [u8; 3] {
    let r = (c >> 11) & 0x1f;
    let g = (c >> 5) & 0x3f;
    let b = c & 0x1f;
    [((r << 3) | (r >> 2)) as u8, ((g << 2) | (g >> 4)) as u8, ((b << 3) | (b >> 2)) as u8]
}

/// The four colours a BC1-shaped colour half holds, from two RGB565
/// endpoints and the rule on which form the endpoints pick.
///
/// With `c0 > c1` there are four opaque colours, the two interior ones
/// two-thirds of the way between the endpoints; otherwise three colours
/// and a transparent black. `force_four` takes the four-colour form
/// whatever the endpoints say, which is what BC2 and BC3 always do - their
/// alpha lives in the other half of the block, so the colour half never
/// codes transparency. The interior colours are truncated, as `D3D12`'s
/// own decoder does - the specification leaves the rounding to the
/// implementation and every card truncates.
fn colour_palette(bytes: &[u8], force_four: bool) -> [[u8; 4]; 4] {
    let c0 = u16::from_le_bytes([bytes[0], bytes[1]]);
    let c1 = u16::from_le_bytes([bytes[2], bytes[3]]);
    let (a, b) = (unpack565(c0), unpack565(c1));
    let mut palette = [[0u8; 4]; 4];
    palette[0] = [a[0], a[1], a[2], 255];
    palette[1] = [b[0], b[1], b[2], 255];
    if force_four || c0 > c1 {
        for c in 0..3 {
            palette[2][c] = ((2 * u32::from(a[c]) + u32::from(b[c])) / 3) as u8;
            palette[3][c] = ((u32::from(a[c]) + 2 * u32::from(b[c])) / 3) as u8;
        }
        palette[2][3] = 255;
        palette[3][3] = 255;
    } else {
        for c in 0..3 {
            palette[2][c] = ((u32::from(a[c]) + u32::from(b[c])) / 2) as u8;
        }
        palette[2][3] = 255;
        palette[3] = [0, 0, 0, 0];
    }
    palette
}

/// The 16 two-bit indices of a colour half, texel `i` in bits `2i`.
fn colour_indices(bytes: &[u8]) -> [usize; 16] {
    let raw = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let mut out = [0usize; 16];
    for (i, index) in out.iter_mut().enumerate() {
        *index = ((raw >> (2 * i)) & 3) as usize;
    }
    out
}

/// The 16 texels a palette and its indices make.
fn paint(palette: [[u8; 4]; 4], indices: [usize; 16]) -> Block {
    let mut out = [[0u8; 4]; 16];
    for (texel, index) in out.iter_mut().zip(indices) {
        *texel = palette[index];
    }
    out
}

/// One BC1 block, 8 bytes: two RGB565 endpoints and 16 two-bit indices.
///
/// See [`colour_palette`] for the two forms the endpoints pick between.
pub fn bc1(bytes: &[u8]) -> Block {
    paint(colour_palette(bytes, false), colour_indices(bytes))
}

/// One BC2 block, 16 bytes: a colour half that always codes four opaque
/// colours, then 16 four-bit alphas, texel `i` in bits `4i`.
///
/// The alpha nibble is widened by repeating it (`0xF` is exactly 255), as
/// the hardware's explicit-alpha widening does.
pub fn bc2(bytes: &[u8]) -> Block {
    let half = &bytes[8..16];
    let mut out = paint(colour_palette(half, true), colour_indices(half));
    for (i, texel) in out.iter_mut().enumerate() {
        let nibble = (bytes[i / 2] >> (4 * (i % 2))) & 0xf;
        texel[3] = nibble * 17;
    }
    out
}

/// One BC3 block, 16 bytes: a BC4 block for alpha, then a colour half that
/// always codes four opaque colours.
pub fn bc3(bytes: &[u8]) -> Block {
    let alpha = bc4(&bytes[0..8]);
    let half = &bytes[8..16];
    let mut out = paint(colour_palette(half, true), colour_indices(half));
    for (i, texel) in out.iter_mut().enumerate() {
        texel[3] = alpha[i][3];
    }
    out
}

/// One BC4 block, 8 bytes: two 8-bit endpoints and 16 three-bit indices
/// in 48 bits. Reads as one channel, repeated into alpha as well so a
/// shader can use it as a mask without a second path.
///
/// With `a0 > a1` the six interior values are sevenths of the way
/// between; otherwise there are four, plus a hard 0 and a hard 255.
pub fn bc4(bytes: &[u8]) -> Block {
    let a0 = bytes[0];
    let a1 = bytes[1];
    let mut bits = 0u64;
    for (i, &byte) in bytes[2..8].iter().enumerate() {
        bits |= u64::from(byte) << (8 * i);
    }
    let mut values = [0u8; 8];
    values[0] = a0;
    values[1] = a1;
    if a0 > a1 {
        for i in 2..8u32 {
            let (hi, lo) = (u32::from(a0), u32::from(a1));
            values[i as usize] = (((8 - i) * hi + (i - 1) * lo) / 7) as u8;
        }
    } else {
        for i in 2..6u32 {
            let (hi, lo) = (u32::from(a0), u32::from(a1));
            values[i as usize] = (((6 - i) * hi + (i - 1) * lo) / 5) as u8;
        }
        values[6] = 0;
        values[7] = 255;
    }
    let mut out = [[0u8; 4]; 16];
    for (i, texel) in out.iter_mut().enumerate() {
        let index = ((bits >> (3 * i)) & 7) as usize;
        let v = values[index];
        *texel = [v, v, v, v];
    }
    out
}

/// One BC5 block, 16 bytes: two BC4 blocks, red then green. Alpha is 255
/// and blue is 0, as the format leaves them undefined.
pub fn bc5(bytes: &[u8]) -> Block {
    let (r, g) = (bc4(&bytes[0..8]), bc4(&bytes[8..16]));
    let mut out = [[0u8; 4]; 16];
    for (i, texel) in out.iter_mut().enumerate() {
        *texel = [r[i][0], g[i][0], 0, 255];
    }
    out
}

/// The interpolation weight for `index` of `bits` bits, as
/// `round(index * 64 / (2^bits - 1))`: the table `D3D12` uses, computed
/// rather than copied so no digit can be mistyped.
fn weight(index: u32, bits: u32) -> u32 {
    let last = (1u32 << bits) - 1;
    (index * 64 + last / 2) / last
}

/// BC7's anchor indices: which texel of the second subset of a two-subset
/// block keeps a short index, one entry per partition (64); then the same
/// for the second and third subsets of a three-subset block.
///
/// An anchored texel stores its index one bit shorter than the rest - the
/// top bit is implied 0. **The anchor is not the subset's first texel**:
/// for partition 0 the short index sits at texels 0 and 15, while subset 1
/// of that partition opens at texel 2. It is a table of the format, and it
/// was measured one bit at a time on the card
/// (`inplace::tests::scanning_one_bit_at_a_time_says_where_mode_ones_index_bits_live`).
pub const ANCHOR2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8,
    2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2,
    2, 15, 15, 15, 15, 15, 2, 2, 15,
];
/// See [`ANCHOR2`]: the second subset of a three-subset block.
pub const ANCHOR3A: [u8; 64] = [
    3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5,
    15, 15, 8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15, 3, 15, 5, 5, 5, 8, 5, 10, 5,
    10, 8, 13, 15, 12, 3, 3,
];
/// See [`ANCHOR2`]: the third subset of a three-subset block.
pub const ANCHOR3B: [u8; 64] = [
    15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6,
    10, 15, 15, 10, 8, 15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8, 15, 3, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
];

/// One BC7 mode 6 block, 16 bytes: one subset, four 7-bit channels an
/// endpoint, 4-bit indices, no p-bits and no rotation.
///
/// **Only mode 6.** The other modes need BC7's partition tables - 64
/// patterns for two subsets and 64 for three, 1,024 entries in all - which
/// are constants of the format and cannot be derived; they must be taken
/// from the specification, and guessing them would give wrong colours with
/// nothing said. Mode 6 needs none of that, so it is done and the rest is
/// not: a title that codes in modes 0-5 or 7 will read wrong here until
/// those tables are added.
pub fn bc7_mode6(bytes: &[u8]) -> Option<Block> {
    let mut raw = [0u8; 16];
    raw.copy_from_slice(bytes);
    let mut bits = u128::from_le_bytes(raw);
    // The mode is a unary prefix: six zeros and then a one, for mode 6.
    if bits & 0x7f != 0x40 {
        return None;
    }
    bits >>= 7;
    let takes = |n: u32, bits: &mut u128| {
        let v = (*bits & ((1u128 << n) - 1)) as u32;
        *bits >>= n;
        v
    };
    // R0 G0 B0 A0 R1 G1 B1 A1, seven bits each.
    let mut ep = [[0u32; 4]; 2];
    for e in 0..2 {
        for c in 0..4 {
            ep[e][c] = takes(7, &mut bits);
        }
    }
    let mut out = [[0u8; 4]; 16];
    for texel in out.iter_mut() {
        let index = takes(4, &mut bits);
        let w = weight(index, 4);
        for c in 0..4 {
            let mixed = ((64 - w) * ep[0][c] + w * ep[1][c] + 32) >> 6;
            // Seven bits to eight, by replicating the top bit.
            texel[c] = ((mixed << 1) | (mixed >> 6)) as u8;
        }
    }
    Some(out)
}



/// BC7's two-subset partition table, 64 patterns of 16 texels (x fastest).
///
/// **Read back from a real decoder, not copied from a document.** Each row
/// says which of the two subsets holds each texel; the probe that produced
/// it paints the two subsets black and white, codes every index 0, and asks
/// the card what came out
/// (`inplace::tests::the_card_reads_back_bc7s_two_subset_partition_table`).
/// The shapes agree with what the format is known to hold: 0 is the
/// vertical split, 13 and 14 are horizontal ones, 32 and 33 are the
/// stripes, 26 the checkerboard.
pub const PARTITION2: [[u8; 16]; 64] = [
    [0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1],
    [0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1],
    [0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1],
    [0, 0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 1, 1],
    [0, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1],
    [0, 0, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1],
    [0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1],
    [0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 1],
    [0, 1, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 0],
    [0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0],
    [0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0],
    [0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0, 1],
    [0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0],
    [0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0],
    [0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0],
    [0, 0, 1, 1, 0, 1, 1, 0, 0, 1, 1, 0, 1, 1, 0, 0],
    [0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 0, 1, 0, 0, 0],
    [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0],
    [0, 1, 1, 1, 0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 1, 0],
    [0, 0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0],
    [0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1],
    [0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1],
    [0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0],
    [0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0],
    [0, 0, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0],
    [0, 1, 0, 1, 0, 1, 0, 1, 1, 0, 1, 0, 1, 0, 1, 0],
    [0, 1, 1, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0, 0, 1],
    [0, 1, 0, 1, 1, 0, 1, 0, 1, 0, 1, 0, 0, 1, 0, 1],
    [0, 1, 1, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 1, 0],
    [0, 0, 0, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1, 0, 0, 0],
    [0, 0, 1, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 1, 0, 0],
    [0, 0, 1, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 0, 0],
    [0, 1, 1, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0, 1, 1, 0],
    [0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0, 0, 0, 1, 1],
    [0, 1, 1, 0, 0, 1, 1, 0, 1, 0, 0, 1, 1, 0, 0, 1],
    [0, 0, 0, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0, 0, 0],
    [0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0],
    [0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 0],
    [0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 0, 0],
    [0, 1, 1, 0, 1, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 1],
    [0, 0, 1, 1, 0, 1, 1, 0, 1, 1, 0, 0, 1, 0, 0, 1],
    [0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 0],
    [0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 0, 0, 1, 1, 0],
    [0, 1, 1, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 0, 0, 1],
    [0, 1, 1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0, 1],
    [0, 1, 1, 1, 1, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 1],
    [0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1],
    [0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1],
    [0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0],
    [0, 0, 1, 0, 0, 0, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0],
    [0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1],
];

/// The short-index texel of the second subset in a two-subset block.
pub fn anchor2(partition: usize) -> usize {
    usize::from(ANCHOR2[partition])
}



/// BC7's three-subset partition table, 64 patterns of 16 texels.
///
/// Read back the same way as [`PARTITION2`], with a mode 2 block and three
/// greys (`inplace::tests::the_card_reads_back_bc7s_three_subset_partition_table`).
/// 11, 12 and 13 are the vertical bands, 36 the horizontal one, 38 the
/// checkerboard - the shapes the format is known to hold.
pub const PARTITION3: [[u8; 16]; 64] = [
    [0, 0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 1, 2, 2, 2, 2],
    [0, 0, 0, 1, 0, 0, 1, 1, 2, 2, 1, 1, 2, 2, 2, 1],
    [0, 0, 0, 0, 2, 0, 0, 1, 2, 2, 1, 1, 2, 2, 1, 1],
    [0, 2, 2, 2, 0, 0, 2, 2, 0, 0, 1, 1, 0, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 1, 1, 2, 2],
    [0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 2, 2, 0, 0, 2, 2],
    [0, 0, 2, 2, 0, 0, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 1, 1, 0, 0, 1, 1, 2, 2, 1, 1, 2, 2, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2],
    [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2],
    [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2],
    [0, 0, 1, 2, 0, 0, 1, 2, 0, 0, 1, 2, 0, 0, 1, 2],
    [0, 1, 1, 2, 0, 1, 1, 2, 0, 1, 1, 2, 0, 1, 1, 2],
    [0, 1, 2, 2, 0, 1, 2, 2, 0, 1, 2, 2, 0, 1, 2, 2],
    [0, 0, 1, 1, 0, 1, 1, 2, 1, 1, 2, 2, 1, 2, 2, 2],
    [0, 0, 1, 1, 2, 0, 0, 1, 2, 2, 0, 0, 2, 2, 2, 0],
    [0, 0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 2, 1, 1, 2, 2],
    [0, 1, 1, 1, 0, 0, 1, 1, 2, 0, 0, 1, 2, 2, 0, 0],
    [0, 0, 0, 0, 1, 1, 2, 2, 1, 1, 2, 2, 1, 1, 2, 2],
    [0, 0, 2, 2, 0, 0, 2, 2, 0, 0, 2, 2, 1, 1, 1, 1],
    [0, 1, 1, 1, 0, 1, 1, 1, 0, 2, 2, 2, 0, 2, 2, 2],
    [0, 0, 0, 1, 0, 0, 0, 1, 2, 2, 2, 1, 2, 2, 2, 1],
    [0, 0, 0, 0, 0, 0, 1, 1, 0, 1, 2, 2, 0, 1, 2, 2],
    [0, 0, 0, 0, 1, 1, 0, 0, 2, 2, 1, 0, 2, 2, 1, 0],
    [0, 1, 2, 2, 0, 1, 2, 2, 0, 0, 1, 1, 0, 0, 0, 0],
    [0, 0, 1, 2, 0, 0, 1, 2, 1, 1, 2, 2, 2, 2, 2, 2],
    [0, 1, 1, 0, 1, 2, 2, 1, 1, 2, 2, 1, 0, 1, 1, 0],
    [0, 0, 0, 0, 0, 1, 1, 0, 1, 2, 2, 1, 1, 2, 2, 1],
    [0, 0, 2, 2, 1, 1, 0, 2, 1, 1, 0, 2, 0, 0, 2, 2],
    [0, 1, 1, 0, 0, 1, 1, 0, 2, 0, 0, 2, 2, 2, 2, 2],
    [0, 0, 1, 1, 0, 1, 2, 2, 0, 1, 2, 2, 0, 0, 1, 1],
    [0, 0, 0, 0, 2, 0, 0, 0, 2, 2, 1, 1, 2, 2, 2, 1],
    [0, 0, 0, 0, 0, 0, 0, 2, 1, 1, 2, 2, 1, 2, 2, 2],
    [0, 2, 2, 2, 0, 0, 2, 2, 0, 0, 1, 2, 0, 0, 1, 1],
    [0, 0, 1, 1, 0, 0, 1, 2, 0, 0, 2, 2, 0, 2, 2, 2],
    [0, 1, 2, 0, 0, 1, 2, 0, 0, 1, 2, 0, 0, 1, 2, 0],
    [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 0, 0, 0, 0],
    [0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0],
    [0, 1, 2, 0, 2, 0, 1, 2, 1, 2, 0, 1, 0, 1, 2, 0],
    [0, 0, 1, 1, 2, 2, 0, 0, 1, 1, 2, 2, 0, 0, 1, 1],
    [0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 0, 0, 0, 0, 1, 1],
    [0, 1, 0, 1, 0, 1, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2],
    [0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 2, 1, 2, 1, 2, 1],
    [0, 0, 2, 2, 1, 1, 2, 2, 0, 0, 2, 2, 1, 1, 2, 2],
    [0, 0, 2, 2, 0, 0, 1, 1, 0, 0, 2, 2, 0, 0, 1, 1],
    [0, 2, 2, 0, 1, 2, 2, 1, 0, 2, 2, 0, 1, 2, 2, 1],
    [0, 1, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2, 0, 1, 0, 1],
    [0, 0, 0, 0, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1],
    [0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 2, 2, 2, 2],
    [0, 2, 2, 2, 0, 1, 1, 1, 0, 2, 2, 2, 0, 1, 1, 1],
    [0, 0, 0, 2, 1, 1, 1, 2, 0, 0, 0, 2, 1, 1, 1, 2],
    [0, 0, 0, 0, 2, 1, 1, 2, 2, 1, 1, 2, 2, 1, 1, 2],
    [0, 2, 2, 2, 0, 1, 1, 1, 0, 1, 1, 1, 0, 2, 2, 2],
    [0, 0, 0, 2, 1, 1, 1, 2, 1, 1, 1, 2, 0, 0, 0, 2],
    [0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 2, 2],
    [0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 1, 2, 2, 1, 1, 2],
    [0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 2, 2, 2, 2, 2, 2],
    [0, 0, 2, 2, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 2, 2],
    [0, 0, 2, 2, 1, 1, 2, 2, 1, 1, 2, 2, 0, 0, 2, 2],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 1, 2],
    [0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1],
    [0, 2, 2, 2, 1, 2, 2, 2, 0, 2, 2, 2, 1, 2, 2, 2],
    [0, 1, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2],
    [0, 1, 1, 1, 2, 0, 1, 1, 2, 2, 0, 1, 2, 2, 2, 0],
];

/// The short-index texel of the second subset in a three-subset block.
pub fn anchor3a(partition: usize) -> usize {
    usize::from(ANCHOR3A[partition])
}

/// The short-index texel of the third subset in a three-subset block.
pub fn anchor3b(partition: usize) -> usize {
    usize::from(ANCHOR3B[partition])
}



/// One BC7 block, 16 bytes, whichever of the eight modes it is in: the
/// partition says which subset each texel belongs to, each subset has two
/// endpoints, and each texel's index picks a point between them.
///
/// Returns `None` when the block is not BC7 at all - the mode is a unary
/// prefix of up to eight bits, and eight zero bits name no mode.
pub fn bc7(bytes: &[u8]) -> Option<Block> {
    let mut raw = [0u8; 16];
    raw.copy_from_slice(bytes);
    let mut r = Bits { v: u128::from_le_bytes(raw), n: 0 };
    let mode = r.mode()? as usize;
    let m = &MODES[mode];
    let partition = r.take(m.partition) as usize;
    let rotation = r.take(m.rotation) as usize;
    let index_sel = r.take(m.index_sel);
    let ends = (m.subsets * 2) as usize;

    // Endpoints, a channel at a time: every R, then every G, then every B,
    // then every A.
    let mut ep = [[0u32; 4]; 6];
    for c in 0..3 {
        for e in ep.iter_mut().take(ends) {
            e[c] = r.take(m.color);
        }
    }
    if m.alpha > 0 {
        for e in ep.iter_mut().take(ends) {
            e[3] = r.take(m.alpha);
        }
    }
    if m.pbit {
        // One low bit per endpoint, shared by its channels.
        for e in ep.iter_mut().take(ends) {
            let p = r.take(1);
            for c in 0..4 {
                e[c] = (e[c] << 1) | p;
            }
        }
    }
    if m.shared_pbit {
        // One low bit per subset, shared by both of its endpoints.
        for subset in 0..m.subsets as usize {
            let p = r.take(1);
            for e in ep.iter_mut().skip(subset * 2).take(2) {
                for c in 0..4 {
                    e[c] = (e[c] << 1) | p;
                }
            }
        }
    }
    let extra = u32::from(m.pbit || m.shared_pbit);
    let color_prec = m.color + extra;
    let alpha_prec = if m.alpha > 0 { m.alpha + extra } else { 8 };

    // The indices, one per texel; an anchor's is one bit shorter.
    let mut indices = [0u32; 16];
    for (t, index) in indices.iter_mut().enumerate() {
        let subset = subset_of(m.subsets, partition, t);
        let shorter = anchor_of(m.subsets, partition, subset) == t;
        *index = r.take(m.index - u32::from(shorter));
    }
    let mut second = [0u32; 16];
    if m.secondary > 0 {
        for (t, index) in second.iter_mut().enumerate() {
            let subset = subset_of(m.subsets, partition, t);
            let shorter = anchor_of(m.subsets, partition, subset) == t;
            *index = r.take(m.secondary - u32::from(shorter));
        }
    }

    let mut out = [[0u8; 4]; 16];
    for (t, texel) in out.iter_mut().enumerate() {
        let subset = subset_of(m.subsets, partition, t) * 2;
        let (e0, e1) = (&ep[subset], &ep[subset + 1]);
        let w = weight(indices[t], m.index);
        // Where a mode carries two index sets, the first one drives colour
        // unless index selection says otherwise, in which case the two
        // swap: measured by flipping that bit and watching alpha move.
        let (colour_w, alpha_w) = if m.secondary > 0 {
            let s = weight(second[t], m.secondary);
            if index_sel == 0 {
                (w, s)
            } else {
                (s, w)
            }
        } else {
            (w, w)
        };
        for c in 0..3 {
            texel[c] = mix(unquantize(e0[c], color_prec), unquantize(e1[c], color_prec), colour_w);
        }
        texel[3] = if m.alpha == 0 {
            255
        } else {
            mix(unquantize(e0[3], alpha_prec), unquantize(e1[3], alpha_prec), alpha_w)
        };
    }
    if rotation != 0 {
        // Modes 4 and 5 may put alpha in the first three channels.
        for texel in out.iter_mut() {
            texel.swap(3, rotation - 1);
        }
    }
    Some(out)
}

/// The eight modes, as the format declares them: how many subsets, how many
/// bits each field takes, and whether an endpoint carries a shared p-bit.
///
/// Public so a probe can build a block in a mode with the same numbers the
/// decoder reads it with; the two agreeing says nothing, the card agreeing
/// with both is what the probe is for.
pub struct Mode {
    pub subsets: u32,
    pub partition: u32,
    pub rotation: u32,
    pub index_sel: u32,
    pub color: u32,
    pub alpha: u32,
    /// One low bit per endpoint, shared by its three or four channels.
    pub pbit: bool,
    /// One low bit per subset instead, shared by both of its endpoints.
    /// Measured, not assumed: see the scan in `inplace`'s tests, where a
    /// single bit at 80 lifts exactly the eight texels of subset 0.
    pub shared_pbit: bool,
    pub index: u32,
    pub secondary: u32,
}

/// The mode `mode` of eight, or `None` past the last one.
pub fn bc7_mode(mode: usize) -> Option<&'static Mode> {
    MODES.get(mode)
}

const MODES: [Mode; 8] = [
    // 3 subsets, 4-bit colour with a p-bit, 3-bit indices.
    Mode { subsets: 3, partition: 4, rotation: 0, index_sel: 0, color: 4, alpha: 0, pbit: true, shared_pbit: false, index: 3, secondary: 0 },
    // 2 subsets, 6-bit colour, 3-bit indices.
    Mode { subsets: 2, partition: 6, rotation: 0, index_sel: 0, color: 6, alpha: 0, pbit: false, shared_pbit: true, index: 3, secondary: 0 },
    // 3 subsets, 5-bit colour, 2-bit indices.
    Mode { subsets: 3, partition: 6, rotation: 0, index_sel: 0, color: 5, alpha: 0, pbit: false, shared_pbit: false, index: 2, secondary: 0 },
    // 2 subsets, 7-bit colour with a p-bit per endpoint, 2-bit indices.
    // No alpha, whatever the mode tables in circulation say: the scan finds
    // 4 + 6 + 4*21 + 4 + 30 = 128 bits with no room for one.
    Mode { subsets: 2, partition: 6, rotation: 0, index_sel: 0, color: 7, alpha: 0, pbit: true, shared_pbit: false, index: 2, secondary: 0 },
    // 1 subset, rotation, two index sets, 5-bit colour 6-bit alpha.
    Mode { subsets: 1, partition: 0, rotation: 2, index_sel: 1, color: 5, alpha: 6, pbit: false, shared_pbit: false, index: 2, secondary: 3 },
    // 1 subset, rotation, 7-bit colour 8-bit alpha, two index sets.
    // Measured: 6 + 2 + 2*(7+7+7+8) + 31 + 31 = 128.
    Mode { subsets: 1, partition: 0, rotation: 2, index_sel: 0, color: 7, alpha: 8, pbit: false, shared_pbit: false, index: 2, secondary: 2 },
    // 1 subset, 7-bit everything with a p-bit, 4-bit indices.
    Mode { subsets: 1, partition: 0, rotation: 0, index_sel: 0, color: 7, alpha: 7, pbit: true, shared_pbit: false, index: 4, secondary: 0 },
    // 2 subsets, 5-bit RGBA with a p-bit per endpoint, 2-bit indices.
    // Measured: 8 + 6 + 8*5 + 4 + 30 = 128.
    Mode { subsets: 2, partition: 6, rotation: 0, index_sel: 0, color: 5, alpha: 5, pbit: true, shared_pbit: false, index: 2, secondary: 0 },
];

/// Bits in and out of a block, from the low end, which is the order BC7
/// reads and writes them.
#[derive(Default)]
pub struct Bits {
    v: u128,
    n: u32,
}

impl Bits {
    /// Writes the low `len` bits of `value` at the current position.
    pub fn put(&mut self, value: u32, len: u32) -> &mut Self {
        if len > 0 {
            self.v |= u128::from(value & ((1u32 << len.min(31)) - 1)) << self.n;
            self.n += len;
        }
        self
    }

    /// How many bits have been written.
    pub fn written(&self) -> u32 {
        self.n
    }

    /// The bits written so far, as the block's own bytes.
    pub fn bytes(&self) -> [u8; 16] {
        self.v.to_le_bytes()
    }

    fn take(&mut self, len: u32) -> u32 {
        if len == 0 {
            return 0;
        }
        let x = ((self.v >> self.n) & ((1u128 << len) - 1)) as u32;
        self.n += len;
        x
    }

    /// The mode is a unary prefix: that many zero bits and then a one. Eight
    /// zero bits name no mode, which is how a block that is not BC7 reads.
    fn mode(&mut self) -> Option<u32> {
        let low = (self.v & 0xff) as u8;
        if low == 0 {
            return None;
        }
        let m = low.trailing_zeros();
        self.n = m + 1;
        Some(m)
    }
}

/// Widens a `prec`-bit value to 8 bits by repeating its top bits below, so
/// that the largest value becomes exactly 255.
fn unquantize(v: u32, prec: u32) -> u8 {
    let shift = 8 - prec;
    let low = if 2 * prec >= 8 { v >> (2 * prec - 8) } else { v << (8 - 2 * prec) };
    ((v << shift) | low) as u8
}

/// Which subset a texel belongs to (public so a probe can build blocks
/// with the same tables the decoder reads them with).
pub fn bc7_subset(subsets: u32, partition: usize, texel: usize) -> usize {
    subset_of(subsets, partition, texel)
}

/// Where a subset opens (public for the same reason).
pub fn bc7_anchor(subsets: u32, partition: usize, subset: usize) -> usize {
    anchor_of(subsets, partition, subset)
}

/// Which subset a texel belongs to.
fn subset_of(subsets: u32, partition: usize, texel: usize) -> usize {
    match subsets {
        1 => 0,
        2 => usize::from(PARTITION2[partition][texel]),
        _ => usize::from(PARTITION3[partition][texel]),
    }
}

/// Where a subset's first texel is: its index is stored one bit shorter.
fn anchor_of(subsets: u32, partition: usize, subset: usize) -> usize {
    match (subsets, subset) {
        (1, _) | (_, 0) => 0,
        (2, _) => anchor2(partition),
        (_, 1) => anchor3a(partition),
        (_, _) => anchor3b(partition),
    }
}

/// A point `w` of the way from `a` to `b`, in the 64ths BC7 weights use.
fn mix(a: u8, b: u8, w: u32) -> u8 {
    (((64 - w) * u32::from(a) + w * u32::from(b) + 32) >> 6) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A BC1 block whose endpoints are white and black exercises every
    /// palette entry at once: the four colours are 255, 0, 170 and 85,
    /// which is what two-thirds and one-third of the way between them
    /// are when truncated.
    #[test]
    fn bc1_holds_its_four_colours_and_their_indices() {
        // c0 = 0xFFFF (white) > c1 = 0x0000 (black): four opaque colours.
        let mut block = [0u8; 8];
        block[0..2].copy_from_slice(&0xFFFFu16.to_le_bytes());
        block[2..4].copy_from_slice(&0x0000u16.to_le_bytes());
        // Texel 0 index 0 (white), 1 index 1 (black), 2 index 2, 3 index 3,
        // the rest 0.
        let indices = 0b00_00_00_00_00_00_00_00_00_00_00_00_11_10_01_00u32;
        block[4..8].copy_from_slice(&indices.to_le_bytes());
        let out = bc1(&block);
        assert_eq!(out[0], [255, 255, 255, 255], "index 0 is the first endpoint");
        assert_eq!(out[1], [0, 0, 0, 255], "index 1 is the second");
        assert_eq!(out[2], [170, 170, 170, 255], "index 2 is two thirds of the way");
        assert_eq!(out[3], [85, 85, 85, 255], "index 3 is one third");
        for texel in &out[4..] {
            assert_eq!(*texel, [255, 255, 255, 255]);
        }
    }

    /// With `c0 <= c1` the fourth entry is transparent black and the third
    /// is the midpoint: that is the whole difference between the two modes.
    #[test]
    fn bc1_with_c0_not_above_c1_has_a_transparent_entry() {
        let mut block = [0u8; 8];
        block[0..2].copy_from_slice(&0x0000u16.to_le_bytes());
        block[2..4].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let indices = 0b00_00_00_00_00_00_00_00_00_00_00_00_11_10_01_00u32;
        block[4..8].copy_from_slice(&indices.to_le_bytes());
        let out = bc1(&block);
        assert_eq!(out[0], [0, 0, 0, 255]);
        assert_eq!(out[1], [255, 255, 255, 255]);
        assert_eq!(out[2], [127, 127, 127, 255], "the midpoint, truncated");
        assert_eq!(out[3], [0, 0, 0, 0], "transparent black");
    }

    /// BC2's colour half always codes four opaque colours, even in the
    /// `c0 <= c1` order where BC1 puts a transparent entry; its alpha is 16
    /// four-bit values, each widened by repeating itself.
    #[test]
    fn bc2_has_four_colours_whatever_the_endpoints_say_and_nibble_alpha() {
        let mut block = [0u8; 16];
        // Nibbles run texel 0 low to texel 15 high, two texels a byte.
        block[0] = 0xF0; // texel 0 asks 0, texel 1 asks 15
        block[1] = 0x08; // texel 2 asks 8, texel 3 asks 0
        block[8..10].copy_from_slice(&0x0000u16.to_le_bytes());
        block[10..12].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let indices = 0b00_00_00_00_00_00_00_00_00_00_00_00_11_10_01_00u32;
        block[12..16].copy_from_slice(&indices.to_le_bytes());
        let out = bc2(&block);
        assert_eq!(out[0][3], 0, "0x0 widens to 0");
        assert_eq!(out[1][3], 255, "0xF widens to 255");
        assert_eq!(out[2][3], 8 * 17, "a middle nibble repeats into both halves");
        assert_eq!(
            out[2][0], 85,
            "two parts of the first endpoint to one of the second; here that is the dark one"
        );
        assert_eq!(out[3], [170, 170, 170, 0], "one part dark to two white, and the nibble's alpha");
    }

    /// BC3 takes its alpha from a BC4 block and its colour four ways.
    #[test]
    fn bc3_takes_four_colours_and_its_alpha_from_the_bc4_half() {
        let mut block = [0u8; 16];
        block[0] = 255;
        block[1] = 0;
        // Texel 2 asks for the first interior alpha: (6*255 + 0)/7.
        let mut alpha = 0u64;
        alpha |= 2 << (3 * 2);
        block[2..8].copy_from_slice(&alpha.to_le_bytes()[0..6]);
        block[8..10].copy_from_slice(&0x0000u16.to_le_bytes());
        block[10..12].copy_from_slice(&0xFFFFu16.to_le_bytes());
        // Colour indices: texel 2 asks 2, texel 3 asks 3, the rest 0.
        let colour = 0b00_00_00_00_00_00_00_00_00_00_00_00_11_10_00_00u32;
        block[12..16].copy_from_slice(&colour.to_le_bytes());
        let out = bc3(&block);
        assert_eq!(out[0], [0, 0, 0, 255], "colour index 0, alpha index 0");
        assert_eq!(out[2], [85, 85, 85, 218], "the two halves are independent");
        assert_eq!(out[3], [170, 170, 170, 255], "four colours here too, not a hole");
    }

    /// BC4's eight-value palette, from 255 down to 0 in sevenths.
    #[test]
    fn bc4_interpolates_in_sevenths() {
        let mut block = [0u8; 8];
        block[0] = 255;
        block[1] = 0;
        // Texels 0..8 take indices 0..8 in turn (index 7 repeats).
        let mut bits = 0u64;
        for i in 0..16u32 {
            bits |= u64::from(i % 8) << (3 * i);
        }
        block[2..8].copy_from_slice(&bits.to_le_bytes()[0..6]);
        let out = bc4(&block);
        assert_eq!(out[0][0], 255, "index 0 is the first endpoint");
        assert_eq!(out[1][0], 0, "index 1 is the second");
        assert_eq!(out[2][0], 218, "(6*255 + 0)/7");
        assert_eq!(out[3][0], 182);
        assert_eq!(out[4][0], 145);
        assert_eq!(out[5][0], 109);
        assert_eq!(out[6][0], 72);
        assert_eq!(out[7][0], 36);
    }

    /// Below the endpoints BC4 switches to six values plus a hard 0 and a
    /// hard 1, which is what makes it usable as a mask.
    #[test]
    fn bc4_below_its_endpoints_has_hard_zero_and_one() {
        let mut block = [0u8; 8];
        block[0] = 0;
        block[1] = 255;
        let mut bits = 0u64;
        for i in 0..16u32 {
            bits |= u64::from(i % 8) << (3 * i);
        }
        block[2..8].copy_from_slice(&bits.to_le_bytes()[0..6]);
        let out = bc4(&block);
        assert_eq!(out[6][0], 0, "index 6 is hard zero");
        assert_eq!(out[7][0], 255, "index 7 is hard one");
        // The four interior ones are fifths of the way from 0 to 255.
        assert_eq!(out[2][0], 51);
        assert_eq!(out[3][0], 102);
    }

    /// Mode 6's layout, end to end: a unary mode prefix, four 7-bit channels
/// an endpoint, 4-bit indices, and the interpolation between two
/// endpoints. The block below is built here rather than copied, so the
/// test says what the bits mean instead of agreeing with itself.
#[test]
fn bc7_mode6_reads_its_endpoints_and_indices() {
    // Endpoint 0 black, endpoint 1 white, every texel at index 15 (all of
    // the second endpoint).
    let mut bits: u128 = 0x40; // mode 6
    let mut put = |value: u128, n: u32| {
        bits |= value << 7;
        let shift = 7 + n;
        // Rebuild by shifting what is already there: handled below instead.
        let _ = shift;
    };
    // Written the straightforward way: lay the fields out one after another.
    let mut acc = 0u128;
    let mut len = 0u32;
    let mut push = |acc: &mut u128, len: &mut u32, value: u128, n: u32| {
        *acc |= value << *len;
        *len += n;
    };
    push(&mut acc, &mut len, 0x40, 7); // mode 6 prefix
    for _ in 0..2 {
        push(&mut acc, &mut len, 0, 7); // R
        push(&mut acc, &mut len, 0, 7); // G
        push(&mut acc, &mut len, 0, 7); // B
        push(&mut acc, &mut len, 0, 7); // A
    }
    // The second endpoint to white: rewrite it in place.
    let mut edit = 7 + 4 * 7;
    for _ in 0..4 {
        acc |= 0x7f << edit;
        edit += 7;
    }
    for _ in 0..16 {
        push(&mut acc, &mut len, 15, 4);
    }
    let block = acc.to_le_bytes();
    let out = bc7_mode6(&block).expect("mode 6");
    for texel in &out {
        assert_eq!(*texel, [255, 255, 255, 255], "every texel asked for endpoint 1");
    }
    // The same block with every index at 0 gives endpoint 0, black.
    let mut acc = 0u128;
    let mut len = 0u32;
    let mut push = |acc: &mut u128, len: &mut u32, value: u128, n: u32| {
        *acc |= value << *len;
        *len += n;
    };
    push(&mut acc, &mut len, 0x40, 7);
    for _ in 0..2 {
        for _ in 0..4 {
            push(&mut acc, &mut len, 0, 7);
        }
    }
    let out = bc7_mode6(&acc.to_le_bytes()).expect("mode 6");
    for texel in &out {
        assert_eq!(*texel, [0, 0, 0, 0], "endpoint 0 is all zeroes, alpha included: mode 6 has a real alpha channel");
    }
    // And a block that is not mode 6 is refused rather than misread.
    assert!(bc7_mode6(&[0u8; 16]).is_none(), "mode 0 is not mode 6");
    let _ = put;
    }

    /// BC5 is two BC4 blocks: red from the first, green from the second.
    #[test]
    fn bc5_takes_red_and_green_from_its_two_halves() {
        let mut block = [0u8; 16];
        block[0] = 200;
        block[1] = 100;
        block[8] = 50;
        block[9] = 25;
        // Texel 0 takes index 0 of each half, texel 1 index 1: three bits a
        // texel, so texel 1's bits start at bit 3.
        block[2] |= 1 << 3;
        block[10] |= 1 << 3;
        let out = bc5(&block);
        assert_eq!(out[0], [200, 50, 0, 255], "index 0 of each half");
        assert_eq!(out[1], [100, 25, 0, 255], "index 1 of each half");
    }

    /// What an anchor is, against what a subset's first texel is: two
    /// different things, and this pins the difference so nobody turns one
    /// into the other again.
    ///
    /// Measured on the card, one bit at a time: for partition 0 the short
    /// index sits at texel 15 while subset 1 opens at texel 2.
    #[test]
    fn the_anchor_is_not_the_first_texel_of_its_subset() {
        assert_eq!(ANCHOR2[0], 15, "the format's anchor for partition 0");
        assert_eq!(
            PARTITION2[0].iter().position(|&s| s == 1),
            Some(2),
            "partition 0 opens its second subset at texel 2"
        );
        let disagree = (0..64)
            .filter(|&p| {
                usize::from(ANCHOR2[p]) != PARTITION2[p].iter().position(|&s| s == 1).unwrap_or(0)
            })
            .count();
        assert!(disagree > 0, "if these agree everywhere now, the rule changed");
        assert!(PARTITION2.iter().all(|row| row[0] == 0), "texel 0 is always in subset 0");
        assert!(PARTITION3.iter().all(|row| row[0] == 0), "texel 0 is always in subset 0");
        assert!(
            PARTITION3.iter().all(|row| (0..3).all(|s| row.contains(&s))),
            "a three-subset partition that skips a subset is a misread block"
        );
    }
    /// Three blocks whose decoding was checked channel by channel against
    /// the card's own BC7 decoder (`inplace`'s ignored probes, 96 random
    /// blocks across all eight modes). They sit here so the agreement is
    /// held by a test that needs no device - if a change makes these
    /// disagree, the decoder moved, not the card.
    ///
    /// Packed as 0xAABBGGRR, one word a texel, rows x fastest.
    #[test]
    fn blocks_checked_against_the_card_still_decode_the_same_way() {
        // Mode 1: two subsets, 6-bit colour, a shared p-bit per subset.
        let cases: [([u8; 16], [u32; 16]); 3] = [
            (
                [0x96, 0x4f, 0x1b, 0xa3, 0xd7, 0x30, 0x42, 0xe0, 0x15, 0x6c, 0x6e, 0x95, 0x01, 0x4a, 0x39, 0xf9],
                [
                    0xff713a6f, 0xff5f4da8, 0xff77465e, 0xff5158ad, 0xff6c2e82, 0xff1584c2, 0xff815c3c,
                    0xff068fc7, 0xff1584c2, 0xff7c514d, 0xff5158ad, 0xff6c2e82, 0xff326fb8, 0xff77465e,
                    0xff5f4da8, 0xff5c0cb5,
                ],
            ),
            // Mode 4: one subset, rotation, two index sets, 5-bit colour
            // 6-bit alpha.
            (
                [0x50, 0x27, 0xac, 0x05, 0x71, 0x3b, 0xfa, 0x24, 0x9b, 0xdd, 0x8d, 0x1b, 0x84, 0xba, 0xb6, 0x3f],
                [
                    0x5a84ab39, 0x5ac6b008, 0x5ac69408, 0x5a9a9929, 0x5ab0b018, 0x5a84b639, 0x5a9ab029,
                    0x5ab09f18, 0x5a9aab29, 0x5ac68e08, 0x5a84ab39, 0x5ac6a508, 0x5ab0a518, 0x5ac68e08,
                    0x5ab08e18, 0x5ac6b008,
                ],
            ),
            // Mode 7: two subsets, 5-bit RGBA, a p-bit per endpoint.
            (
                [0x80, 0xf7, 0x09, 0x40, 0xae, 0x45, 0x35, 0xc4, 0xe8, 0xd8, 0xd8, 0xfe, 0x07, 0xa1, 0xf5, 0x74],
                [
                    0xa99b5d2c, 0xb6865d3c, 0x6d45a604, 0x6d45a604, 0x9d42b634, 0xb6865d3c, 0x9bb25d1c,
                    0xcf3fc766, 0x9d42b634, 0x9d42b634, 0x8ec75d0c, 0x8ec75d0c, 0xb6865d3c, 0x9d42b634,
                    0xff3cd796, 0xa99b5d2c,
                ],
            ),
        ];
        for (block, want) in cases {
            let got = bc7(&block).expect("a BC7 block");
            for texel in 0..16 {
                assert_eq!(
                    u32::from_le_bytes(got[texel]),
                    want[texel],
                    "texel {texel} of {block:02x?}: {:?}",
                    got[texel]
                );
            }
        }
    }

    /// A block of eight zero bits names no mode, and a decoder must say so
    /// rather than read one.
    #[test]
    fn a_block_with_no_mode_is_not_read() {
        assert!(bc7(&[0u8; 16]).is_none(), "eight zero bits name no mode");
        // Mode 7 is the last one; its prefix is seven zeros and a one.
        assert!(bc7(&[0b1000_0000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_some());
    }

}