use wellen::BitVecRef;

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
fn top_byte_mask(width: u16) -> u8 {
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

    /// Decode a `wellen::BitVecRef` into our IEEE 1800 dual-plane representation.
    pub fn from_wellen(bv: BitVecRef<'_>, declared_width: u16) -> Self {
        let width = declared_width.max(bv.width().min(u16::MAX as u32) as u16);

        // Fast path: 2-state big-endian bytes (zero X/Z bits).
        if let Some(be) = bv.be_bytes() {
            if width <= 64 {
                let mut v = 0u64;
                for &b in be {
                    v = (v << 8) | (b as u64);
                }
                v &= width_mask_u64(width);
                return Self {
                    width,
                    val_u64: v,
                    xz_u64: 0,
                    val_bin: None,
                    xz_bin: None,
                    has_x: false,
                    has_z: false,
                };
            } else {
                let nbytes = (width as usize).div_ceil(8);
                let mut val_le = vec![0u8; nbytes];
                // `be` is MSB-first; copy from LSB end into `val_le`.
                for (i, &b) in be.iter().rev().take(nbytes).enumerate() {
                    val_le[i] = b;
                }
                if let Some(last) = val_le.last_mut() {
                    *last &= top_byte_mask(width);
                }
                return Self {
                    width,
                    val_u64: 0,
                    xz_u64: 0,
                    val_bin: Some(val_le),
                    xz_bin: Some(vec![0u8; nbytes]),
                    has_x: false,
                    has_z: false,
                };
            }
        }

        // General 4-state / 9-state path.
        // wellen::Bit numeric codes: 0='0', 1='1', 2='x', 3='z', 4='h', 5='u', 6='w', 7='l', 8='-'
        if width <= 64 {
            let mut val = 0u64;
            let mut xz = 0u64;
            let mut has_x = false;
            let mut has_z = false;
            for (idx, bit) in bv.iter_lsb_to_msb().enumerate() {
                if idx >= width as usize {
                    break;
                }
                let mask = 1u64 << idx;
                match u8::from(bit) {
                    0 | 7 => {} // '0', 'l' (val=0, xz=0)
                    1 | 4 => {
                        val |= mask;
                    } // '1', 'h' (val=1, xz=0)
                    3 => {
                        xz |= mask;
                        has_z = true;
                    } // 'z' (IEEE 1800: val=0, xz=1)
                    _ => {
                        val |= mask;
                        xz |= mask;
                        has_x = true;
                    } // 'x', 'u', 'w', '-' (IEEE 1800: val=1, xz=1)
                }
            }
            Self {
                width,
                val_u64: val,
                xz_u64: xz,
                val_bin: None,
                xz_bin: None,
                has_x,
                has_z,
            }
        } else {
            let nbytes = (width as usize).div_ceil(8);
            let mut val = vec![0u8; nbytes];
            let mut xz = vec![0u8; nbytes];
            let mut has_x = false;
            let mut has_z = false;
            for (idx, bit) in bv.iter_lsb_to_msb().enumerate() {
                if idx >= width as usize {
                    break;
                }
                let byte_i = idx / 8;
                let mask = 1u8 << (idx % 8);
                match u8::from(bit) {
                    0 | 7 => {}
                    1 | 4 => {
                        val[byte_i] |= mask;
                    }
                    3 => {
                        xz[byte_i] |= mask;
                        has_z = true;
                    }
                    _ => {
                        val[byte_i] |= mask;
                        xz[byte_i] |= mask;
                        has_x = true;
                    }
                }
            }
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use wellen::States;

    #[test]
    fn test_all_x_narrow_and_wide() {
        let a = BitVec4::all_x(1);
        assert_eq!(a.val_u64, 1);
        assert_eq!(a.xz_u64, 1);
        assert!(a.has_x && !a.has_z);

        let b = BitVec4::all_x(32);
        assert_eq!(b.val_u64, 0xFFFF_FFFF);
        assert_eq!(b.xz_u64, 0xFFFF_FFFF);
        assert!(b.has_x && !b.has_z);

        let c = BitVec4::all_x(128);
        assert_eq!(c.val_bin.as_ref().unwrap(), &vec![0xFFu8; 16]);
        assert_eq!(c.xz_bin.as_ref().unwrap(), &vec![0xFFu8; 16]);
        assert!(c.has_x && !c.has_z);

        let d = BitVec4::all_x(70);
        assert_eq!(d.val_bin.as_ref().unwrap().len(), 9);
        assert_eq!(d.val_bin.as_ref().unwrap()[8], 0x3F);
        assert_eq!(d.xz_bin.as_ref().unwrap().len(), 9);
        assert_eq!(d.xz_bin.as_ref().unwrap()[8], 0x3F);
    }

    #[test]
    fn test_two_state_narrow_and_wide() {
        let raw = [0xDEu8, 0xAD, 0xBE, 0xEF];
        let bv = BitVecRef::new(States::Two, 32, &raw);
        let decoded = BitVec4::from_wellen(bv, 32);
        assert_eq!(decoded.val_u64, 0xDEAD_BEEF);
        assert_eq!(decoded.xz_u64, 0);
        assert!(!decoded.has_x && !decoded.has_z);

        let mut wide_be = [0u8; 16];
        wide_be[0] = 0xAA;
        wide_be[15] = 0x55;
        let wbv = BitVecRef::new(States::Two, 128, &wide_be);
        let wd = BitVec4::from_wellen(wbv, 128);
        let le = wd.val_bin.as_ref().unwrap();
        assert_eq!(le[0], 0x55);
        assert_eq!(le[15], 0xAA);
        assert!(!wd.has_x && !wd.has_z);
    }

    #[test]
    fn test_four_state_mixed() {
        // 4 bits packed 2 bits per symbol, MSB first in wellen FourValue:
        // bit3='z'(3=11), bit2='x'(2=10), bit1='1'(1=01), bit0='0'(0=00) => 0b11_10_01_00 = 0xE4
        let raw = [0xE4u8];
        let bv = BitVecRef::new(States::Four, 4, &raw);
        let d = BitVec4::from_wellen(bv, 4);
        // IEEE 1800:
        // val (aval): bit3=0 (z), bit2=1 (x), bit1=1 (1), bit0=0 (0) -> 0b0110 = 0x6
        // xz  (bval): bit3=1 (z), bit2=1 (x), bit1=0 (1), bit0=0 (0) -> 0b1100 = 0xC
        assert_eq!(d.val_u64, 0b0110);
        assert_eq!(d.xz_u64, 0b1100);
        assert!(d.has_x && d.has_z);
        assert_eq!(d.xz_u64 & d.val_u64, 0b0100); // X bit (ab = 11)
        assert_eq!(d.xz_u64 & !d.val_u64, 0b1000); // Z bit (ab = 01)
    }
}
