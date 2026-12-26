//! Private, short-lived backing for edits that have not committed yet.
//! A snapshot owns its exact bytes until the last copy is released.
use std::{
    collections::BTreeMap,
    fs::File,
    hash::{DefaultHasher, Hasher},
    io::{self, Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex, OnceLock, Weak},
};

type Open = dyn Fn() -> io::Result<File> + Send + Sync;

#[derive(Default)]
pub(super) struct Scratch {
    open: OnceLock<Box<Open>>,
    current: Mutex<Weak<Mutex<Store>>>,
}

struct Store {
    file: File,
    next: u64,
    // Re-editing an earlier page should not grow the file on every pass.
    free: BTreeMap<usize, Vec<u64>>,
}

pub(super) struct Chunk {
    store: Arc<Mutex<Store>>,
    offset: u64,
    len: usize,
    capacity: usize,
    fingerprint: u64,
}

fn fingerprint(data: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(data);
    hash.finish()
}

impl Scratch {
    pub(super) fn enable(&self, open: impl Fn() -> io::Result<File> + Send + Sync + 'static) {
        self.open.get_or_init(|| Box::new(open));
    }

    pub(super) fn enabled(&self) -> bool {
        self.open.get().is_some()
    }

    pub(super) fn store(&self, data: &[u8]) -> io::Result<Chunk> {
        let store = {
            let mut weak = self.current.lock().unwrap();
            if let Some(store) = weak.upgrade() {
                store
            } else {
                let open = self.open.get().ok_or(io::ErrorKind::Unsupported)?;
                let store = Arc::new(Mutex::new(Store {
                    file: open()?,
                    next: 0,
                    free: BTreeMap::new(),
                }));
                *weak = Arc::downgrade(&store);
                store
            }
        };
        let mut writer = store.lock().unwrap();
        let capacity = data.len().next_multiple_of(4096);
        // Track allocated space separately from the physical file length.
        // Writes extend the file as needed, with no resize per page.
        let offset = writer
            .free
            .get_mut(&capacity)
            .and_then(Vec::pop)
            .unwrap_or_else(|| {
                let offset = writer.next;
                writer.next += capacity as u64;
                offset
            });
        writer.file.seek(SeekFrom::Start(offset))?;
        if let Err(error) = writer.file.write_all(data) {
            writer.free.entry(capacity).or_default().push(offset);
            return Err(error);
        }
        drop(writer);
        Ok(Chunk {
            store,
            offset,
            len: data.len(),
            capacity,
            fingerprint: fingerprint(data),
        })
    }
}

impl Chunk {
    pub(super) fn read(&self) -> io::Result<String> {
        let mut data = vec![0; self.len];
        let mut store = self.store.lock().unwrap();
        store.file.seek(SeekFrom::Start(self.offset))?;
        store.file.read_exact(&mut data)?;
        drop(store);
        // These bytes can be written straight to SQLite without parsing.
        // A complete but damaged read must also abort the transaction.
        if fingerprint(&data) != self.fingerprint {
            return Err(io::ErrorKind::InvalidData.into());
        }
        String::from_utf8(data).map_err(|_| io::ErrorKind::InvalidData.into())
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        self.store
            .lock()
            .unwrap()
            .free
            .entry(self.capacity)
            .or_default()
            .push(self.offset);
    }
}
