use std::collections::{HashMap, HashSet};
use std::io::{SeekFrom, Read, Write, Seek, Result, Error, ErrorKind};
use std::fs::{File, OpenOptions};
use std::ops::{Drop};
use std::rc::Rc;
use std::cell::RefCell;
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

    pub fn evict(&mut self, pool : &[Rc<RefCell<PoolElement>>]) -> Option<usize>{
        for i in 0..self.list.len(){
            let index = self.list[i]; 
            if Rc::strong_count(&pool[index]) == 1{
                self.list.remove(i); 
                return Some(index); 
            }
        }

        None
    }
}

#[derive(Copy, Clone, Debug)]
struct PoolElement{
    pub page: Page, 
    page_id: u64,
    dirty: bool
}

impl PoolElement{
    pub fn new() -> Self{
        Self { page: [0; PAGE_SIZE], page_id: 0, dirty: false}
    }
}

struct BufferPoolManager{
    pool: [Rc<RefCell<PoolElement>>; POOL_CAPACITY],
    disk_manager: DiskManager,
    pool_map: HashMap<u64, usize>,
    pool_fsm: HashSet<usize>,
    eviction_algorithm: FifoAlgorithm
}

impl BufferPoolManager{   
    pub fn new() -> Self{
        Self { 
            pool: std::array::from_fn(|_| Rc::new(RefCell::new(PoolElement::new()))), 
            pool_map: HashMap::new(),
            pool_fsm: (0..POOL_CAPACITY).collect(),
            disk_manager: DiskManager::new(DB_FILENAME).unwrap(), 
            eviction_algorithm: FifoAlgorithm { list: Vec::new() }
        }
    }

    pub fn fetch_page(&mut self, page_id: u64) -> Result<Rc<RefCell<PoolElement>>>{
        if self.pool_map.contains_key(&page_id){
            let pool_index = *self.pool_map.get(&page_id).unwrap(); 
            
            return Ok(Rc::clone(&self.pool[pool_index]));
        }

        if self.pool_map.len() < POOL_CAPACITY{
            let page = self.disk_manager.read_page(page_id)?; 

            // find free space in cache, place page there
            let pool_index = *self.pool_fsm.iter().next().unwrap(); 
            self.pool[pool_index] = Rc::new(RefCell::new(PoolElement{page: page, page_id : page_id, dirty: false})); 
            self.eviction_algorithm.enter_cache(pool_index);

            self.pool_map.insert(page_id, pool_index);
            self.pool_fsm.remove(&pool_index); 

            return Ok(self.pool[pool_index].clone());
        }


        // Find the first page that is eligible for eviction
        let evicted_index = match self.eviction_algorithm.evict(&self.pool){
            Some(index) => index,
            None => return Err(Error::from(ErrorKind::StorageFull))
        }; 

        {
            let mut evicted_page = self.pool[evicted_index].borrow_mut(); 
            let page_id = evicted_page.page_id; 

            if evicted_page.dirty{
                self.disk_manager.write_page(&mut evicted_page.page, page_id)?;
            }

            self.pool_map.remove(&evicted_page.page_id);
        }
        // Insert new page 
        let new_page = self.disk_manager.read_page(page_id)?; 
        self.pool[evicted_index] = Rc::new(RefCell::new(PoolElement{page: new_page, page_id: page_id, dirty: false})); 
        self.eviction_algorithm.enter_cache(evicted_index);

        self.pool_map.insert(page_id, evicted_index); 

        return Ok(self.pool[evicted_index].clone());
    }

    pub fn fetch_page_mut(&mut self, page_id: u64) -> Result<&mut Page>{
        todo!()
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

    #[test]
    fn fetch_correct_page(){
        let mut expected: [u8; PAGE_SIZE] = [2; PAGE_SIZE];
        let mut file = OpenOptions::new().create(true).write(true).open(DB_FILENAME).unwrap();

        file.write_all(&mut expected); 

        let mut buf_pool_manager = BufferPoolManager::new(); 
        let actual = buf_pool_manager.fetch_page(0).unwrap();

        assert_eq!(expected, actual.borrow().page);
    }

    #[test]
    fn fetch_multiple_correct_page(){
        let mut page : [u8; PAGE_SIZE] = [0; PAGE_SIZE];
        let mut file = OpenOptions::new().create(true).write(true).append(true).open(DB_FILENAME).unwrap(); 

        for i in 0..=255{
            page[0] = i; 
            file.write_all(&mut page);
        }

        // Randomly fetch pages
        let mut buffer_pool_manager = BufferPoolManager::new(); 
        let mut page_ids: Vec<u64> = (0..=255).collect(); 
        shuffle_page_ids(&mut page_ids);

        for id in page_ids{
            page[0] = id as u8;
            let actual = buffer_pool_manager.fetch_page(id).unwrap().borrow().page; 
            assert_eq!(page, actual); 
        }
    }

    #[test]
    fn test_overflow_pool(){
        let mut page: [u8; PAGE_SIZE] = [0; PAGE_SIZE]; 
        let mut file = OpenOptions::new().create(true).write(true).append(true).open(DB_FILENAME).unwrap(); 
    
        for i in 0..=255{
            page[0] = i as u8; 
            file.write_all(&mut page); 
        }

        // Randomly fetch pages
        let mut buffer_pool_manager = BufferPoolManager::new(); 
        let mut page_ids: Vec<u64> = (0..=255).collect(); 
        shuffle_page_ids(&mut page_ids);

        let mut fetched_pages = Vec::new(); 
        for id in &page_ids[0..POOL_CAPACITY]{
            page[0] = *id as u8;
            let actual = buffer_pool_manager.fetch_page(*id).unwrap(); 
            assert_eq!(page, actual.borrow().page); 
            fetched_pages.push(actual); 
        }

        let err = buffer_pool_manager.fetch_page(page_ids[POOL_CAPACITY]).unwrap_err(); 
        assert_eq!(err.kind(), ErrorKind::StorageFull); 
    }
}