// A Virtual Hard Disk image shares .vhd. VHDL source text holds no NUL byte.
pub(super) fn binary(data: &[u8]) -> bool {
    data[..data.len().min(8000)].contains(&0)
}
