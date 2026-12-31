use std::collections::{HashMap, HashSet};
use std::io::{SeekFrom, Read, Write, Seek, Result, Error, ErrorKind};
use std::fs::{File, OpenOptions};
use std::ops::{Drop};
use std::rc::Rc;
use std::cell::{Ref, RefCell, RefMut};
const PAGE_SIZE: usize = 4096; 
const POOL_CAPACITY: usize = 32; 
const DB_FILENAME: &str = "database.txt";

type Page = [u8; PAGE_SIZE];

pub struct DiskManager{
    file: File
}

impl DiskManager{
    pub fn new(filename : &str) -> Result<Self>{
        let file = OpenOptions::new().create(true).read(true).write(true).open(filename)?;
        Ok(Self{file: file})
    }

    pub fn read_page(&mut self, page_id: u64) -> Result<Page>{
        if page_id > u64::MAX/(PAGE_SIZE as u64) {
            return Err(Error::from(ErrorKind::NotSeekable));
        } 

        let mut buffer = [0; PAGE_SIZE];

        let offset = page_id * (PAGE_SIZE as u64); 
        self.file.seek(SeekFrom::Start(offset as u64))?;
        
        let mut bytes = 0; 
        while bytes < PAGE_SIZE{
            match self.file.read(&mut buffer[bytes..]){
                Ok(0) => {
                    return Err(Error::from(ErrorKind::UnexpectedEof));
                }
                Ok(n) => {
                    bytes += n; 
                } 
                // retry
                Err(e) if e.kind() == ErrorKind::Interrupted => {}, 
                Err(other) => {
                    return Err(other);
                }
            };
        }
        
        Ok(buffer)
    }

    // Can only mutate page on disk if page is mutable!
    pub fn write_page(&mut self, page: &mut Page, page_id: u64) -> Result<()>{
        if page_id > u64::MAX/(PAGE_SIZE as u64) {
            return Err(Error::from(ErrorKind::NotSeekable));
        }        

        let offset = page_id * (PAGE_SIZE as u64); 
        self.file.seek(SeekFrom::Start(offset))?; 

        let mut bytes: usize = 0;
        while bytes < PAGE_SIZE{
            match self.file.write(&mut page[bytes..]){
                Ok(0) => {
                    return Err(Error::from(ErrorKind::WriteZero));
                }
                Ok(n) => {
                    bytes += n; 
                } 
                // retry
                Err(e) if e.kind() == ErrorKind::Interrupted => {}, 
                Err(other) => {
                    return Err(other);
                }
            };
        }

        Ok(())
    }

    pub fn flush_buffer(&mut self)-> Result<()>{
        self.file.sync_all()
    }
}

struct FifoAlgorithm{
    list: Vec<usize>
}

impl FifoAlgorithm{
    pub fn size(&self) -> usize{
        self.list.len()
    }

    pub fn enter_cache(&mut self, entry: usize){
        self.list.insert(0, entry);
    }

    pub fn victim(&self, pool: &[Rc<PoolElement>]) -> Option<usize>{
        for &index in self.list.iter().rev(){
            if Rc::strong_count(&pool[index]) == 1{
                return Some(index);
            }
        }
        None
    }

    pub fn remove(&mut self, frame_index: usize){
        if let Some(position) = self.list.iter().position(|&index| index == frame_index){
            self.list.remove(position);
        }
    }
}

#[derive(Clone, Debug)]
struct PoolElement{
    page: RefCell<Page>, 
    page_id: u64,
    dirty: RefCell<bool>
}

// NOTE: May panic on conflicting reads and writes. 
impl PoolElement{
    pub fn new(page: Page, page_id: u64) -> Self{
        Self { page: RefCell::new(page), page_id: page_id, dirty: RefCell::new(false)}
    }

    pub fn read(&self) -> Ref<'_, Page>{
        self.page.borrow()
    }

    pub fn write(&self) -> RefMut<'_, Page>{
        let mut dirty = self.dirty.borrow_mut(); 
        *dirty = true;  
        self.page.borrow_mut()
    }
}

#[derive(Debug)]
struct FlushError{
    io_error: Option<Error>, 
    blocked_by_borrow: bool
}
struct BufferPoolManager{
    pool: [Rc<PoolElement>; POOL_CAPACITY],
    disk_manager: DiskManager,
    pool_map: HashMap<u64, usize>,
    pool_fsm: HashSet<usize>,
    eviction_algorithm: FifoAlgorithm,
    filename: String
}

impl BufferPoolManager{   
    pub fn new(filename: &str) -> Self{
        Self { 
            pool: std::array::from_fn(|_| Rc::new(PoolElement::new([0; PAGE_SIZE], 0))), 
            pool_map: HashMap::new(),
            pool_fsm: (0..POOL_CAPACITY).collect(),
            disk_manager: DiskManager::new(filename).unwrap(), 
            eviction_algorithm: FifoAlgorithm { list: Vec::new() },
            filename: String::from(filename)
        }
    }

    pub fn fetch_page(&mut self, page_id: u64) -> Result<Rc<PoolElement>>{
        if self.pool_map.contains_key(&page_id){
            let pool_index = *self.pool_map.get(&page_id).unwrap(); 
            return Ok(self.pool[pool_index].clone());
        }
        
        if !self.pool_fsm.is_empty(){
            let page = self.disk_manager.read_page(page_id)?; 

            let pool_index = *self.pool_fsm.iter().next().unwrap(); 
            self.pool[pool_index] = Rc::new(PoolElement::new(page, page_id)); 

            self.eviction_algorithm.enter_cache(pool_index);

            self.pool_map.insert(page_id, pool_index);
            self.pool_fsm.remove(&pool_index); 

            return Ok(self.pool[pool_index].clone());
        }

        // Find the first page that is eligible for eviction
        let evicted_index = match self.eviction_algorithm.victim(&self.pool){
            Some(index) => index,
            None => return Err(Error::from(ErrorKind::StorageFull))
        }; 

        // If this fails, nothing else should run
        let new_page = self.disk_manager.read_page(page_id)?;
        
        self.flush_frame(evicted_index, true).map_err(|err| {
            err.io_error.unwrap_or_else(|| Error::new(
                ErrorKind::WouldBlock, "frame is currently borrowed"
            ))
        })?;
        self.pool_map.remove(&self.pool[evicted_index].page_id);
        self.pool_fsm.insert(evicted_index);
        self.eviction_algorithm.remove(evicted_index);

        // Insert new page 
        self.pool[evicted_index] = Rc::new(PoolElement::new(new_page, page_id)); 
        
        self.eviction_algorithm.enter_cache(evicted_index);
        self.pool_map.insert(page_id, evicted_index); 
        self.pool_fsm.remove(&evicted_index);

        return Ok(self.pool[evicted_index].clone());
    }

    // Write a resident frame, leaving it dirty if borrowing or writing fails.
    fn flush_frame(&mut self, pool_index: usize, sync: bool) -> std::result::Result<(), FlushError>{
        let frame = &self.pool[pool_index];
        let mut dirty = frame.dirty.try_borrow_mut().map_err(|_| FlushError{
            io_error: None, blocked_by_borrow: true
        })?;

        if !*dirty{
            return Ok(());
        }

        let mut page = frame.page.try_borrow_mut().map_err(|_| FlushError{
            io_error: None, blocked_by_borrow: true
        })?;

        self.disk_manager.write_page(&mut page, frame.page_id).map_err(|e| FlushError{
            io_error: Some(e), blocked_by_borrow: false
        })?;

        if sync{
            self.disk_manager.flush_buffer().map_err(|e| FlushError{
                io_error: Some(e), blocked_by_borrow: false
            })?;             
        }


        *dirty = false;
        Ok(())
    }

    // Allows for client to periodically flush dirty pages
    // Prefered to relying on drop since errors can be caught
    pub fn flush(&mut self) -> std::result::Result<(), FlushError>{
        let mut err = FlushError{io_error: None, blocked_by_borrow: false}; 
        let mut is_error = false; 
        for pool_index in 0..POOL_CAPACITY{
            if self.pool_fsm.contains(&pool_index){
                continue
            }
            if let Err(frame_error) = self.flush_frame(pool_index,false){
                is_error = true;
                err.blocked_by_borrow = err.blocked_by_borrow | frame_error.blocked_by_borrow;
                if err.io_error.is_none(){
                    err.io_error = frame_error.io_error;
                }
            }
        }

        if let Err(e) = self.disk_manager.flush_buffer(){
            is_error = true; 
            if err.io_error.is_none(){
                err.io_error = Some(e);
            }
        };


        if is_error{
            return Err(err);
        }

        Ok(())
    }
}

// Attemps to flush dirty pages on shutdown
impl Drop for BufferPoolManager{
    fn drop(&mut self) {
        if let Err(e) = self.flush(){
            eprintln!("buffer pool manager shutdown flush failed {:?}", e)
        }
    }
}

// Unit tests
#[cfg(test)]
mod disk_manager_tests{
    use std::fs;

    use super::*; 

    // Test helper functions
    fn shuffle_page_ids(page_ids: &mut [u64]){
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher;

        let random = RandomState::new();
        for i in (1..page_ids.len()).rev() {
            let j = (random.hash_one(i) % (i + 1) as u64) as usize;
            page_ids.swap(i, j);
        }
    }

    #[test]
    fn rejects_overflowing_page_id() {
        let filename = std::env::temp_dir().join(format!(
            "mdb-overflowing-page-id-{}.db",
            std::process::id()
        ));
        let page = [5; PAGE_SIZE];
        fs::write(&filename, page).unwrap();

        let mut manager = DiskManager::new(filename.to_str().unwrap()).unwrap();
        let overflowing_page_id = u64::MAX / PAGE_SIZE as u64 + 1;
        let read_error = manager.read_page(overflowing_page_id).unwrap_err();
        let write_error = manager
            .write_page(&mut [9; PAGE_SIZE], overflowing_page_id)
            .unwrap_err();
        let first_page = manager.read_page(0).unwrap();
        fs::remove_file(&filename).unwrap();

        assert_eq!(read_error.kind(), ErrorKind::NotSeekable);
        assert_eq!(write_error.kind(), ErrorKind::NotSeekable);
        assert_eq!(first_page, page);
    }

    #[test]
    fn rejects_incomplete_page_at_eof() {
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher;

        let filename = std::env::temp_dir().join(format!(
            "mdb-incomplete-page-{}.db",
            std::process::id()
        ));
        
        // A randomly seeded hasher supplies a length without another dependency.
        let length = (RandomState::new().hash_one(()) % (PAGE_SIZE - 1) as u64) as usize + 1;
        fs::write(&filename, vec![5; length]).unwrap();

        let mut manager = DiskManager::new(filename.to_str().unwrap()).unwrap();
        let error = manager.read_page(0).unwrap_err();
        fs::remove_file(&filename).unwrap();

        assert_eq!(error.kind(), ErrorKind::UnexpectedEof, "page length: {length}");
    }
    
    #[test]
    fn reads_correct_page(){
        let filename = std::env::temp_dir().join(format!(
            "mdb-reads-correct-page-{}.db",
            std::process::id()
        ));
        let mut page: [u8; 4096] = [5; PAGE_SIZE];
        {
            let mut file = OpenOptions::new().create(true).write(true).open(&filename).unwrap();
            file.write(&mut page);
            file.flush(); 
        }

        let mut manager = DiskManager::new(filename.to_str().unwrap()).unwrap();
        let read_page = manager.read_page(0).unwrap();

        assert_eq!(read_page, page);
        fs::remove_file(&filename).unwrap();
    }

    #[test]
    fn writes_correct_page(){
        let filename = std::env::temp_dir().join(format!(
            "mdb-writes-correct-page-{}.db",
            std::process::id()
        ));
        let mut page = [5; PAGE_SIZE];
        {
            let mut manager = DiskManager::new(filename.to_str().unwrap()).unwrap();
            manager.write_page(&mut page, 0).unwrap(); 
        }

        let mut file = OpenOptions::new().create(true).read(true).write(true).open(&filename).unwrap();
        let mut buf = [0; PAGE_SIZE];
        file.read(&mut buf).unwrap();
        
        assert_eq!(buf, page);
        
        fs::remove_file(&filename).unwrap();
    }

    #[test]
    fn multiple_correct_writes(){
        let filename = std::env::temp_dir().join(format!(
            "mdb-multiple-correct-writes-{}.db",
            std::process::id()
        ));

        // Place marker at beginning of page
        let mut page: [u8; PAGE_SIZE] = [0; PAGE_SIZE]; 
        let mut manager = DiskManager::new(filename.to_str().unwrap()).unwrap();
        
        let mut page_ids: Vec<u64> = (0..=255).collect();
        shuffle_page_ids(&mut page_ids);
        for page_id in page_ids {
            page[0] = page_id as u8;
            manager.write_page(&mut page, page_id).unwrap();
        }

        let mut file = OpenOptions::new().create(true).read(true).write(true).open(&filename).unwrap();
        
        let mut buf = [1; PAGE_SIZE];
        
        for i in (0..256).rev(){
            page[0] = i as u8; 
            file.seek(SeekFrom::Start((PAGE_SIZE *(i)) as u64)).unwrap();
            file.read(&mut buf).unwrap();

            assert_eq!(buf, page); 
        }

        fs::remove_file(&filename).unwrap();
    }

    #[test]
    fn multiple_correct_reads(){
        let filename = std::env::temp_dir().join(format!(
            "mdb-multiple-correct-reads-{}.db",
            std::process::id()
        ));
        let mut page: [u8; PAGE_SIZE] = [0; PAGE_SIZE];
        let mut file = OpenOptions::new().create(true).write(true).open(&filename).unwrap();
        
        for i in 0..256{
            page[0] = i as u8; 
            file.seek(SeekFrom::Start((i * PAGE_SIZE) as u64));
            file.write(&page); 
        }

        let mut manager = DiskManager::new(filename.to_str().unwrap()).unwrap();
        
        let mut page_ids: Vec<u64> = (0..=255).collect();
        shuffle_page_ids(&mut page_ids);
        for page_id in page_ids {
            let buf = manager.read_page(page_id).unwrap();
            page[0] = page_id as u8;

            assert_eq!(page, buf);
        }

        fs::remove_file(&filename).unwrap();
    }
}

#[cfg(test)]
mod buffer_pool_tests{
    use super::*; 
    use std::fs; 

    // Test helper functions
    fn shuffle_page_ids(page_ids: &mut [u64]){
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher;

        let random = RandomState::new();
        for i in (1..page_ids.len()).rev() {
            let j = (random.hash_one(i) % (i + 1) as u64) as usize;
            page_ids.swap(i, j);
        }
    }

    fn init(test_name: &str) -> (File, BufferPoolManager){
        let filename = std::env::temp_dir().join(format!(
            "{}-{}.db",
            test_name,
            std::process::id()
        ));

        let file = OpenOptions::new().create(true).write(true).append(true).open(&filename).unwrap();
        let bpm = BufferPoolManager::new(&filename.to_str().unwrap()); 
        (file, bpm)
    }

    fn cleanup(test_name: &str){
        let filename = std::env::temp_dir().join(format!(
            "{}-{}.db",
            test_name,
            std::process::id()
        ));

        fs::remove_file(filename); 
    }

    #[test]
    fn fetch_correct_page(){
        let (mut file, mut buf_pool_manager) = init("fetch_correct_page"); 
        
        let mut expected: [u8; PAGE_SIZE] = [2; PAGE_SIZE];
        file.write_all(&mut expected); 
        
        let actual = buf_pool_manager.fetch_page(0).unwrap();
        assert_eq!(expected, *actual.read());
        cleanup("fetch_correct_page"); 
    }

    #[test]
    fn fetch_multiple_correct_page(){
        let (mut file, mut buffer_pool_manager) = init("fetch_multiple_correct_page");
        let mut page : [u8; PAGE_SIZE] = [0; PAGE_SIZE];

        for i in 0..=255{
            page[0] = i; 
            file.write_all(&mut page);
        }

        // Randomly fetch pages
        let mut page_ids: Vec<u64> = (0..=255).collect(); 
        shuffle_page_ids(&mut page_ids);

        for id in page_ids{
            page[0] = id as u8;
            let actual = *buffer_pool_manager.fetch_page(id).unwrap().read();
            assert_eq!(page, actual); 
        }

        cleanup("fetch_multiple_correct_page");
    }

    #[test]
    fn test_overflow_pool(){
        let (mut file, mut buffer_pool_manager) = init("test_overflow_pool");
        let mut page: [u8; PAGE_SIZE] = [0; PAGE_SIZE]; 
    
        for i in 0..=255{
            page[0] = i as u8; 
            file.write_all(&mut page); 
        }

        // Randomly fetch pages
        let mut page_ids: Vec<u64> = (0..=255).collect(); 
        shuffle_page_ids(&mut page_ids);

        let mut fetched_pages = Vec::new(); 
        for id in &page_ids[0..POOL_CAPACITY]{
            page[0] = *id as u8;
            let actual = buffer_pool_manager.fetch_page(*id).unwrap(); 
            assert_eq!(page, *actual.read()); 
            fetched_pages.push(actual); 
        }

        let err = buffer_pool_manager.fetch_page(page_ids[POOL_CAPACITY]).unwrap_err(); 
        assert_eq!(err.kind(), ErrorKind::StorageFull); 
        cleanup("test_overflow_pool");
    }

    fn with_pool(test_name: &str, test: impl FnOnce(BufferPoolManager)){
        let (mut file, manager) = init(test_name);
        file.set_len(0).unwrap();
        file.write_all(&vec![7; (POOL_CAPACITY + 2) * PAGE_SIZE]).unwrap();
        file.write_all(&[8; PAGE_SIZE / 2]).unwrap();
        drop(file);
        test(manager);
        cleanup(test_name);
    }

    #[test]
    fn flush_retries_borrowed_frames_and_cleans_successful_writes(){
        with_pool("flush_retry", |mut manager| {
            let first = manager.fetch_page(0).unwrap();
            let second = manager.fetch_page(1).unwrap();
            let mut guard = first.write();
            guard.fill(9);
            second.write().fill(10);

            let error = manager.flush().unwrap_err();
            assert!(error.blocked_by_borrow);
            assert!(error.io_error.is_none());
            assert!(*first.dirty.borrow());
            assert!(!*second.dirty.borrow());
            assert_eq!(manager.disk_manager.read_page(1).unwrap(), [10; PAGE_SIZE]);

            drop(guard);
            manager.flush().unwrap();
            assert!(!*first.dirty.borrow());
            assert_eq!(manager.disk_manager.read_page(0).unwrap(), [9; PAGE_SIZE]);
        });
    }

    #[test]
    fn flush_frame_keeps_failed_writes_dirty_and_skips_clean_frames(){
        with_pool("flush_frame_error", |mut manager| {
            let page = manager.fetch_page(0).unwrap();
            let index = manager.pool_map[&0];
            manager.disk_manager.file = File::open(&manager.filename).unwrap();
            let guard = page.read();
            manager.flush_frame(index, true).unwrap();
            drop(guard);

            page.write().fill(9);
            let error = manager.flush_frame(index, true).unwrap_err();
            assert!(error.io_error.is_some());
            assert!(!error.blocked_by_borrow);
            assert!(*page.dirty.borrow());

            manager.disk_manager = DiskManager::new(&manager.filename).unwrap();
            manager.flush_frame(index, true).unwrap();
            assert!(!*page.dirty.borrow());
            assert_eq!(manager.disk_manager.read_page(0).unwrap(), [9; PAGE_SIZE]);
        });
    }

    #[test]
    fn dirty_eviction_persists_before_shutdown(){
        with_pool("dirty_eviction", |mut manager| {
            manager.fetch_page(0).unwrap().write().fill(9);
            for id in 1..=POOL_CAPACITY as u64{
                drop(manager.fetch_page(id).unwrap());
            }
            assert!(!manager.pool_map.contains_key(&0));
            assert_eq!(manager.disk_manager.read_page(0).unwrap(), [9; PAGE_SIZE]);
            assert_eq!(*manager.fetch_page(0).unwrap().read(), [9; PAGE_SIZE]);
        });
    }

    #[test]
    fn failed_eviction_write_preserves_pool(){
        with_pool("failed_eviction_write", |mut manager| {
            manager.fetch_page(0).unwrap().write().fill(9);
            for id in 1..POOL_CAPACITY as u64{ drop(manager.fetch_page(id).unwrap()); }
            let state = (manager.pool_map.clone(), manager.pool_fsm.clone(), manager.eviction_algorithm.list.clone());
            manager.disk_manager.file = File::open(&manager.filename).unwrap();
            assert!(manager.fetch_page(POOL_CAPACITY as u64).is_err());
            assert_eq!((manager.pool_map.clone(), manager.pool_fsm.clone(), manager.eviction_algorithm.list.clone()), state);
            let page = manager.fetch_page(0).unwrap();
            assert!(*page.dirty.borrow());
            assert_eq!(*page.read(), [9; PAGE_SIZE]);
            drop(page);
            manager.disk_manager = DiskManager::new(&manager.filename).unwrap();
            drop(manager.fetch_page(POOL_CAPACITY as u64).unwrap());
            assert!(!manager.pool_map.contains_key(&0));
            assert_eq!(manager.disk_manager.read_page(0).unwrap(), [9; PAGE_SIZE]);
        });
    }

    #[test]
    fn failed_fetch_preserves_pool(){
        for full in [false, true]{
            for (id, kind) in [((POOL_CAPACITY + 3) as u64, ErrorKind::UnexpectedEof),
                ((POOL_CAPACITY + 2) as u64, ErrorKind::UnexpectedEof),
                (u64::MAX / PAGE_SIZE as u64 + 1, ErrorKind::NotSeekable)]{
                with_pool("failed_fetch", |mut manager| {
                    let count = if full { POOL_CAPACITY } else { 1 };
                    for id in 0..count as u64{
                        drop(manager.fetch_page(id).unwrap());
                    }
                    let map = manager.pool_map.clone();
                    let free = manager.pool_fsm.clone();
                    let queue = manager.eviction_algorithm.list.clone();
                    assert_eq!(manager.fetch_page(id).unwrap_err().kind(), kind);
                    assert_eq!(manager.pool_map, map);
                    assert_eq!(manager.pool_fsm, free);
                    assert_eq!(manager.eviction_algorithm.list, queue, "page {id}, full={full}");
                    for id in 0..=count as u64{
                        assert_eq!(*manager.fetch_page(id).unwrap().read(), [7; PAGE_SIZE]);
                    }
                });
            }
        }
    }

    #[test]
    fn repeated_fetch_shares_page_when_pool_is_pinned(){
        with_pool("repeated_fetch", |mut manager| {
            let pages: Vec<_> = (0..POOL_CAPACITY as u64)
                .map(|id| manager.fetch_page(id).unwrap()).collect();
            let cached = manager.fetch_page(0).unwrap();
            assert!(Rc::ptr_eq(&pages[0], &cached));
            cached.write().fill(9);
            assert_eq!(*pages[0].read(), [9; PAGE_SIZE]);
            assert_eq!(manager.pool_map.len(), POOL_CAPACITY);
            assert!(manager.pool_fsm.is_empty());
            assert_eq!(manager.eviction_algorithm.size(), POOL_CAPACITY);
        });
    }

    #[test]
    fn eviction_waits_for_last_handle_and_preserves_pinned_pages(){
        with_pool("release_pins", |mut manager| {
            let mut pages: Vec<_> = (0..POOL_CAPACITY as u64)
                .map(|id| manager.fetch_page(id).unwrap()).collect();
            let last = pages[1].clone();
            drop(pages.remove(1));
            assert_eq!(manager.fetch_page(POOL_CAPACITY as u64).unwrap_err().kind(), ErrorKind::StorageFull);
            drop(last);
            assert_eq!(*manager.fetch_page(POOL_CAPACITY as u64).unwrap().read(), [7; PAGE_SIZE]);
            assert!(!manager.pool_map.contains_key(&1));
            for (id, page) in (0..POOL_CAPACITY as u64).filter(|id| *id != 1).zip(&pages){
                assert!(Rc::ptr_eq(page, &manager.fetch_page(id).unwrap()));
                assert_eq!(*page.read(), [7; PAGE_SIZE]);
            }
        });
    }

    #[test]
    fn shutdown_persists_dirty_pages_with_or_without_pins(){
        for pinned in [false, true]{
            with_pool("shutdown_persists", |mut manager| {
                let mut pages: Vec<_> = (0..3).map(|id| manager.fetch_page(id).unwrap()).collect();
                for (id, page) in pages.iter().enumerate(){ page.write().fill(10 + id as u8); }
                if !pinned { pages.clear(); }
                let filename = manager.filename.clone();
                drop(manager);
                let mut disk = DiskManager::new(&filename).unwrap();
                for id in 0..3{ assert_eq!(disk.read_page(id).unwrap(), [10 + id as u8; PAGE_SIZE]); }
                assert_eq!(disk.read_page(3).unwrap(), [7; PAGE_SIZE]);
            });
        }
    }
}
