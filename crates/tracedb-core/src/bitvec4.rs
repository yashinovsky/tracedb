/// IEEE 1800 (`vpi_user.h` `s_vpi_vecval` / SV DPI `svLogicVecVal`) dual-plane 4-state bit vector:
///   xz=0, val=0 -> '0'  (ab = 00)
///   xz=0, val=1 -> '1'  (ab = 10)
///   xz=1, val=1 -> 'X'  (ab = 11)
///   xz=1, val=0 -> 'Z'  (ab = 01)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitVec4 {
    pub width: u16,
    pub val_u64: u64,
    pub xz_u64: u64,
    pub val_bin: Option<Vec<u8>>,
    pub xz_bin: Option<Vec<u8>>,
    pub has_x: bool,
    pub has_z: bool,
}

#[inline]
pub fn width_mask_u64(width: u16) -> u64 {
    if width == 0 {
        0
    } else if width >= 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    }
}

#[inline]
pub fn top_byte_mask(width: u16) -> u8 {
    if width == 0 {
        return 0;
    }
    let rem = width % 8;
    if rem == 0 { 0xFF } else { (1u8 << rem) - 1 }
}

impl BitVec4 {
    /// Initial all-X state for a signal of the given bit width (IEEE 1800: val=1, xz=1).
    pub fn all_x(width: u16) -> Self {
        if width <= 64 {
            let mask = width_mask_u64(width);
            Self {
                width,
                val_u64: mask,
                xz_u64: mask,
                val_bin: None,
                xz_bin: None,
                has_x: width > 0,
                has_z: false,
            }
        } else {
            let nbytes = (width as usize).div_ceil(8);
            let mut ones = vec![0xFFu8; nbytes];
            if let Some(last) = ones.last_mut() {
                *last = top_byte_mask(width);
            }
            Self {
                width,
                val_u64: 0,
                xz_u64: 0,
                val_bin: Some(ones.clone()),
                xz_bin: Some(ones),
                has_x: true,
                has_z: false,
            }
        }
    }

    /// All-zero 2-state value for a signal of the given bit width (IEEE 1800: val=0, xz=0).
    pub fn zero(width: u16) -> Self {
        if width <= 64 {
            Self {
                width,
                val_u64: 0,
                xz_u64: 0,
                val_bin: None,
                xz_bin: None,
                has_x: false,
                has_z: false,
            }
        } else {
            let nbytes = (width as usize).div_ceil(8);
            Self {
                width,
                val_u64: 0,
                xz_u64: 0,
                val_bin: Some(vec![0u8; nbytes]),
                xz_bin: Some(vec![0u8; nbytes]),
                has_x: false,
                has_z: false,
            }
        }
    }

    /// Construct from IEEE 1800 `(aval, bval)` 64-bit planes.
    /// Unused upper bits are masked off; when `width > 64`, the 64-bit planes are
    /// zero-extended into little-endian `val_bin`/`xz_bin`.
    pub fn from_u64_planes(width: u16, aval: u64, bval: u64) -> Self {
        if width <= 64 {
            let mask = width_mask_u64(width);
            let v = aval & mask;
            let xz = bval & mask;
            Self {
                width,
                val_u64: v,
                xz_u64: xz,
                val_bin: None,
                xz_bin: None,
                has_x: (v & xz) != 0,
                has_z: (!v & xz) != 0,
            }
        } else {
            let nbytes = (width as usize).div_ceil(8);
            let mut val_le = vec![0u8; nbytes];
            let mut xz_le = vec![0u8; nbytes];
            val_le[..8].copy_from_slice(&aval.to_le_bytes());
            xz_le[..8].copy_from_slice(&bval.to_le_bytes());
            Self {
                width,
                val_u64: 0,
                xz_u64: 0,
                val_bin: Some(val_le),
                xz_bin: Some(xz_le),
                has_x: (aval & bval) != 0,
                has_z: (!aval & bval) != 0,
            }
        }
    }

    /// Construct from little-endian byte planes `(aval_le, bval_le)` for both narrow (`<=64b`)
    /// and wide (`>64b`) vectors. Masks unused upper bits above `width`.
    pub fn from_le_planes(width: u16, aval_le: &[u8], bval_le: &[u8]) -> Self {
        if width <= 64 {
            let mut abuf = [0u8; 8];
            let mut bbuf = [0u8; 8];
            let alen = aval_le.len().min(8);
            let blen = bval_le.len().min(8);
            abuf[..alen].copy_from_slice(&aval_le[..alen]);
            bbuf[..blen].copy_from_slice(&bval_le[..blen]);
            return Self::from_u64_planes(
                width,
                u64::from_le_bytes(abuf),
                u64::from_le_bytes(bbuf),
            );
        }

        let nbytes = (width as usize).div_ceil(8);
        let mut val = vec![0u8; nbytes];
        let mut xz = vec![0u8; nbytes];
        let alen = aval_le.len().min(nbytes);
        let blen = bval_le.len().min(nbytes);
        val[..alen].copy_from_slice(&aval_le[..alen]);
        xz[..blen].copy_from_slice(&bval_le[..blen]);

        let mask = top_byte_mask(width);
        if let Some(last) = val.last_mut() {
            *last &= mask;
        }
        if let Some(last) = xz.last_mut() {
            *last &= mask;
        }

        let (has_x, has_z) = scan_xz_bytes(&val, &xz);
        Self {
            width,
            val_u64: 0,
            xz_u64: 0,
            val_bin: Some(val),
            xz_bin: Some(xz),
            has_x,
            has_z,
        }
    }

    /// Construct directly from IEEE 1800 `s_vpi_vecval` / SV DPI `svLogicVecVal` 32-bit word
    /// arrays (`aval_words`, `bval_words`, LSB word first). Works for both narrow (`<=64b`) and
    /// arbitrarily wide (`>64b`, e.g., 70b, 128b, 2048b) signals.
    pub fn from_vpi_words(width: u16, aval_words: &[u32], bval_words: &[u32]) -> Self {
        if width <= 64 {
            let a0 = aval_words.first().copied().unwrap_or(0) as u64;
            let a1 = aval_words.get(1).copied().unwrap_or(0) as u64;
            let b0 = bval_words.first().copied().unwrap_or(0) as u64;
            let b1 = bval_words.get(1).copied().unwrap_or(0) as u64;
            return Self::from_u64_planes(width, a0 | (a1 << 32), b0 | (b1 << 32));
        }

        let nbytes = (width as usize).div_ceil(8);
        let mut val = vec![0u8; nbytes];
        let mut xz = vec![0u8; nbytes];

        for (wi, &w) in aval_words.iter().enumerate() {
            let base = wi * 4;
            if base >= nbytes {
                break;
            }
            let bytes = w.to_le_bytes();
            let take = (nbytes - base).min(4);
            val[base..base + take].copy_from_slice(&bytes[..take]);
        }
        for (wi, &w) in bval_words.iter().enumerate() {
            let base = wi * 4;
            if base >= nbytes {
                break;
            }
            let bytes = w.to_le_bytes();
            let take = (nbytes - base).min(4);
            xz[base..base + take].copy_from_slice(&bytes[..take]);
        }

        let mask = top_byte_mask(width);
        if let Some(last) = val.last_mut() {
            *last &= mask;
        }
        if let Some(last) = xz.last_mut() {
            *last &= mask;
        }

        let (has_x, has_z) = scan_xz_bytes(&val, &xz);
        Self {
            width,
            val_u64: 0,
            xz_u64: 0,
            val_bin: Some(val),
            xz_bin: Some(xz),
            has_x,
            has_z,
        }
    }
}

#[inline]
fn scan_xz_bytes(val: &[u8], xz: &[u8]) -> (bool, bool) {
    let mut has_x = false;
    let mut has_z = false;
    for (&a, &b) in val.iter().zip(xz.iter()) {
        if (a & b) != 0 {
            has_x = true;
        }
        if (!a & b) != 0 {
            has_z = true;
        }
        if has_x && has_z {
            break;
        }
    }
    (has_x, has_z)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_masks() {
        assert_eq!(width_mask_u64(0), 0);
        assert_eq!(width_mask_u64(1), 1);
        assert_eq!(width_mask_u64(4), 0xF);
        assert_eq!(width_mask_u64(64), u64::MAX);
        assert_eq!(width_mask_u64(128), u64::MAX);

        assert_eq!(top_byte_mask(0), 0);
        assert_eq!(top_byte_mask(1), 0x01);
        assert_eq!(top_byte_mask(8), 0xFF);
        assert_eq!(top_byte_mask(70), 0x3F);
        assert_eq!(top_byte_mask(128), 0xFF);
    }

    #[test]
    fn test_all_x_and_zero_narrow_and_wide() {
        let a = BitVec4::all_x(1);
        assert_eq!(a.val_u64, 1);
        assert_eq!(a.xz_u64, 1);
        assert!(a.has_x && !a.has_z);
        assert!(a.val_bin.is_none() && a.xz_bin.is_none());

        let z0 = BitVec4::zero(1);
        assert_eq!(z0.val_u64, 0);
        assert_eq!(z0.xz_u64, 0);
        assert!(!z0.has_x && !z0.has_z);

        let b = BitVec4::all_x(32);
        assert_eq!(b.val_u64, 0xFFFF_FFFF);
        assert_eq!(b.xz_u64, 0xFFFF_FFFF);
        assert!(b.has_x && !b.has_z);

        let c = BitVec4::all_x(128);
        assert_eq!(c.val_bin.as_ref().unwrap(), &vec![0xFFu8; 16]);
        assert_eq!(c.xz_bin.as_ref().unwrap(), &vec![0xFFu8; 16]);
        assert!(c.has_x && !c.has_z);

        let zw = BitVec4::zero(128);
        assert_eq!(zw.val_bin.as_ref().unwrap(), &vec![0u8; 16]);
        assert_eq!(zw.xz_bin.as_ref().unwrap(), &vec![0u8; 16]);
        assert!(!zw.has_x && !zw.has_z);

        let d = BitVec4::all_x(70);
        assert_eq!(d.val_bin.as_ref().unwrap().len(), 9);
        assert_eq!(d.val_bin.as_ref().unwrap()[8], 0x3F);
        assert_eq!(d.xz_bin.as_ref().unwrap().len(), 9);
        assert_eq!(d.xz_bin.as_ref().unwrap()[8], 0x3F);
        assert!(d.has_x && !d.has_z);
    }

    #[test]
    fn test_from_u64_planes_masking_and_xz() {
        // bit3='Z'(val=0,xz=1), bit2='X'(val=1,xz=1), bit1='1'(val=1,xz=0), bit0='0'(val=0,xz=0)
        // Add garbage in bits 4..63 that must be masked off.
        let bv = BitVec4::from_u64_planes(4, 0xFFFF_FFF0 | 0b0110, 0xFFFF_FFF0 | 0b1100);
        assert_eq!(bv.val_u64, 0b0110);
        assert_eq!(bv.xz_u64, 0b1100);
        assert!(bv.has_x && bv.has_z);
        assert_eq!(bv.val_u64 & bv.xz_u64, 0b0100); // X
        assert_eq!(!bv.val_u64 & bv.xz_u64, 0b1000); // Z

        // Pure Z (no X)
        let pure_z = BitVec4::from_u64_planes(8, 0x00, 0xA5);
        assert!(!pure_z.has_x && pure_z.has_z);

        // Pure X (no Z)
        let pure_x = BitVec4::from_u64_planes(8, 0xFF, 0x0F);
        assert!(pure_x.has_x && !pure_x.has_z);

        // Width > 64 promoted cleanly to binary planes
        let wide = BitVec4::from_u64_planes(70, 0xDEAD_BEEF_0000_0001, 0x0000_0000_0000_0001);
        assert_eq!(wide.val_u64, 0);
        assert_eq!(wide.xz_u64, 0);
        assert!(wide.has_x && !wide.has_z);
        let vb = wide.val_bin.as_ref().unwrap();
        assert_eq!(vb.len(), 9);
        assert_eq!(vb[0], 0x01);
        assert_eq!(vb[8], 0x00);
    }

    #[test]
    fn test_from_le_planes_narrow_and_wide() {
        // Narrow 32-bit
        let narrow = BitVec4::from_le_planes(32, &[0xEF, 0xBE, 0xAD, 0xDE], &[0, 0, 0, 0]);
        assert_eq!(narrow.val_u64, 0xDEAD_BEEF);
        assert_eq!(narrow.xz_u64, 0);
        assert!(!narrow.has_x && !narrow.has_z);

        // Non-byte-aligned 70-bit: top byte has unmasked garbage bits 6..7 that must be cleared
        let mut a = [0u8; 9];
        let mut b = [0u8; 9];
        a[8] = 0xC0; // bits 70..71 out-of-range
        b[8] = 0xC0; // would look like X if unmasked!
        let clean = BitVec4::from_le_planes(70, &a, &b);
        assert_eq!(clean.val_bin.as_ref().unwrap()[8], 0);
        assert_eq!(clean.xz_bin.as_ref().unwrap()[8], 0);
        assert!(!clean.has_x && !clean.has_z);

        // Set real Z at bit 69 (bit 5 of byte 8) and X at bit 0
        a[0] = 0x01;
        b[0] = 0x01;
        a[8] = 0xC0;
        b[8] = 0xE0; // bit 5 = 1 (in range), bits 6..7 out-of-range
        let mixed = BitVec4::from_le_planes(70, &a, &b);
        assert_eq!(mixed.val_bin.as_ref().unwrap()[8], 0x00);
        assert_eq!(mixed.xz_bin.as_ref().unwrap()[8], 0x20);
        assert!(mixed.has_x && mixed.has_z);
    }

    #[test]
    fn test_from_vpi_words_parity() {
        // Narrow 48-bit spanning 2 u32 VPI words
        let a_words = [0x1234_5678u32, 0xFFFF_ABCDu32];
        let b_words = [0x0000_000Fu32, 0xFFFF_0000u32];
        let vpi_narrow = BitVec4::from_vpi_words(48, &a_words, &b_words);
        let u64_narrow = BitVec4::from_u64_planes(48, 0xABCD_1234_5678, 0x0000_0000_000F);
        assert_eq!(vpi_narrow, u64_narrow);
        assert!(vpi_narrow.has_x); // bit 3 has a=1,b=1 (0x8 & 0xF)
        assert!(vpi_narrow.has_z); // bits 0..2 have a=0,b=1

        // 70-bit spanning 3 u32 VPI words
        let a70 = [0xCAFE_BABE, 0x0123_4567, 0xFFFF_FF3F];
        let b70 = [0x0000_0000, 0x0000_0000, 0xFFFF_FF20];
        let v70 = BitVec4::from_vpi_words(70, &a70, &b70);
        let mut a70_le = Vec::new();
        for w in a70 {
            a70_le.extend_from_slice(&w.to_le_bytes());
        }
        let mut b70_le = Vec::new();
        for w in b70 {
            b70_le.extend_from_slice(&w.to_le_bytes());
        }
        let le70 = BitVec4::from_le_planes(70, &a70_le[..9], &b70_le[..9]);
        assert_eq!(v70, le70);
        assert!(v70.has_x && !v70.has_z);

        // 128-bit spanning 4 u32 VPI words
        let a128 = [0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];
        let b128 = [0, 0, 0, 0x8000_0000]; // MSB bit 127 = Z (aval=0, bval=1)
        let v128 = BitVec4::from_vpi_words(128, &a128, &b128);
        assert!(!v128.has_x && v128.has_z);
        assert_eq!(v128.val_bin.as_ref().unwrap().len(), 16);
        assert_eq!(v128.xz_bin.as_ref().unwrap()[15], 0x80);

        // 2048-bit spanning 64 u32 VPI words
        let mut a2048 = vec![0u32; 64];
        let mut b2048 = vec![0u32; 64];
        a2048[63] = 0x8000_0000;
        b2048[63] = 0x8000_0000; // bit 2047 = X
        let v2048 = BitVec4::from_vpi_words(2048, &a2048, &b2048);
        assert_eq!(v2048.val_bin.as_ref().unwrap().len(), 256);
        assert_eq!(v2048.val_bin.as_ref().unwrap()[255], 0x80);
        assert_eq!(v2048.xz_bin.as_ref().unwrap()[255], 0x80);
        assert!(v2048.has_x && !v2048.has_z);
    }
}
