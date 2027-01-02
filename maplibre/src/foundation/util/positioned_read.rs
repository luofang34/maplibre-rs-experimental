//! Reads at an absolute file offset through a handle that several threads share.

use std::{fs::File, io};

/// Fills `buf` from `offset`, failing with [`io::ErrorKind::UnexpectedEof`] when the file is
/// shorter. Concurrent calls on one handle do not disturb each other.
#[cfg(unix)]
pub(crate) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

/// Fills `buf` from `offset`, failing with [`io::ErrorKind::UnexpectedEof`] when the file is
/// shorter. Each call names its own offset, so concurrent calls on one handle do not disturb
/// each other even though Windows also moves the handle's cursor.
#[cfg(windows)]
pub(crate) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;

    let mut rest = buf;
    let mut at = offset;
    while !rest.is_empty() {
        match file.seek_read(rest, at) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => {
                rest = std::mem::take(&mut rest)
                    .get_mut(read..)
                    .unwrap_or_default();
                at = at.saturating_add(read as u64);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_sharing_a_handle_read_their_own_ranges_and_a_short_file_is_an_error() {
        let path = std::env::temp_dir().join(format!(
            "maplibre_positioned_read_{}.bin",
            std::process::id()
        ));
        let bytes: Vec<u8> = (0..=255_u8).cycle().take(64 * 1024).collect();
        std::fs::write(&path, &bytes).expect("write file");
        let file = File::open(&path).expect("open file");

        std::thread::scope(|scope| {
            for thread in 0..4_usize {
                let (file, bytes) = (&file, &bytes);
                scope.spawn(move || {
                    for round in 0..200_usize {
                        let start = (thread * 7919 + round * 311) % (bytes.len() - 512);
                        let mut buf = [0_u8; 512];
                        read_exact_at(file, &mut buf, start as u64).expect("range inside file");
                        assert_eq!(buf[..], bytes[start..start + 512]);
                    }
                });
            }
        });

        let mut past_end = [0_u8; 16];
        let error = read_exact_at(&file, &mut past_end, bytes.len() as u64 - 8)
            .expect_err("only eight bytes are left");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        read_exact_at(&file, &mut [], u64::MAX / 4).expect("an empty read touches nothing");

        drop(file);
        std::fs::remove_file(&path).expect("remove file");
    }
}
