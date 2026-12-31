//! 为 ZIP 读取器提供独立游标，只在当前部件内读取文件，克隆时不复制文档或依赖系统的共享偏移量。
use std::{
    fs::File,
    io::{self, BufReader, Cursor, Read, Seek, SeekFrom},
    ops::Range,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub(super) enum Source<'a> {
    Bytes(Cursor<&'a [u8]>),
    Disk {
        reader: Arc<Mutex<BufReader<File>>>,
        start: u64,
        size: u64,
        position: u64,
    },
}
impl Source<'_> {
    /// 锁定已通过尾部检查的 ZIP 切片，去掉自解压前缀及其他附带字节。
    pub(super) fn file(file: File, range: Range<usize>) -> Self {
        Self::Disk {
            reader: Arc::new(Mutex::new(BufReader::with_capacity(super::CHUNK, file))),
            start: range.start as u64,
            size: range.len() as u64,
            position: 0,
        }
    }
}
impl Read for Source<'_> {
    /// 文件句柄始终由同一个缓冲读取器持有，每个 ZIP 游标维护各自的相对位置。
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Bytes(c) => c.read(buf),
            Self::Disk {
                reader,
                start,
                size,
                position,
            } => {
                let cap = buf.len().min(size.saturating_sub(*position) as usize);
                if cap == 0 {
                    return Ok(0);
                }
                let mut r = reader
                    .lock()
                    .map_err(|_| io::Error::other("ZIP reader unavailable"))?;
                let target = *start + *position;
                let at = r.stream_position()?;
                if target != at {
                    if let Ok(delta) = i64::try_from(i128::from(target) - i128::from(at)) {
                        r.seek_relative(delta)?;
                    } else {
                        r.seek(SeekFrom::Start(target))?;
                    }
                }
                let read = r.read(&mut buf[..cap])?;
                *position += read as u64;
                Ok(read)
            }
        }
    }
}
impl Seek for Source<'_> {
    /// 只移动当前视图的游标，下一次读取时再访问物理源。
    fn seek(&mut self, offset: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Bytes(c) => c.seek(offset),
            Self::Disk { size, position, .. } => {
                *position = match offset {
                    SeekFrom::Start(pos) => Some(pos),
                    SeekFrom::End(delta) => size.checked_add_signed(delta),
                    SeekFrom::Current(delta) => position.checked_add_signed(delta),
                }
                .ok_or(io::ErrorKind::InvalidInput)?;
                Ok(*position)
            }
        }
    }
}
