use std::collections::{HashMap, HashSet};
use std::io::{SeekFrom, Read, Write, Seek, Result, Error, ErrorKind};
use std::fs::{File, OpenOptions};
use std::iter;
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

trait EvictionAlgorithm{
    fn cache(&mut self, index: usize);
    
    fn evict(&mut self, index: usize);

    // Records a cache hit on a resident frame
    fn access(&mut self, index: usize);

    // Returns the next frame to evict without removing it
    fn victim(&mut self, is_evictable: impl Fn(usize) -> bool) -> Option<usize>;
}

struct FifoAlgorithm{
    list: Vec<usize>
}

impl EvictionAlgorithm for FifoAlgorithm{
    fn cache(&mut self, index: usize){
        self.list.push(index);
    }

    fn evict(&mut self, index: usize) {
        if let Some(position) = self.list.iter().position(|&elem| elem == index){
            self.list.remove(position);
        }
    }
    
    // FIFO ignores hits
    fn access(&mut self, _index: usize){}

    fn victim(&mut self, is_evictable: impl Fn(usize) -> bool) -> Option<usize>{
        self.list.iter().copied().find(|&index| is_evictable(index))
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
struct BufferPoolManager<T: EvictionAlgorithm>{
    pool: [Rc<PoolElement>; POOL_CAPACITY],
    disk_manager: DiskManager,
    pool_map: HashMap<u64, usize>,
    pool_fsm: HashSet<usize>,
    eviction_algorithm: T,
    filename: String
}

impl<T: EvictionAlgorithm> BufferPoolManager<T>{   
    pub fn new(filename: &str, eviction_algorithm: T) -> Self{
        Self { 
            pool: std::array::from_fn(|_| Rc::new(PoolElement::new([0; PAGE_SIZE], 0))), 
            pool_map: HashMap::new(),
            pool_fsm: (0..POOL_CAPACITY).collect(),
            disk_manager: DiskManager::new(filename).unwrap(), 
            eviction_algorithm: eviction_algorithm,
            filename: String::from(filename)
        }
    }

    pub fn fetch_page(&mut self, page_id: u64) -> Result<Rc<PoolElement>>{
        if self.pool_map.contains_key(&page_id){
            let pool_index = *self.pool_map.get(&page_id).unwrap(); 
            self.eviction_algorithm.access(pool_index);
            return Ok(self.pool[pool_index].clone());
        }
        
        if !self.pool_fsm.is_empty(){
            let page = self.disk_manager.read_page(page_id)?; 

            let pool_index = *self.pool_fsm.iter().next().unwrap(); 
            self.pool[pool_index] = Rc::new(PoolElement::new(page, page_id)); 

            self.eviction_algorithm.cache(pool_index);

            self.pool_map.insert(page_id, pool_index);
            self.pool_fsm.remove(&pool_index); 

            return Ok(self.pool[pool_index].clone());
        }

        // Find the first page that is eligible for eviction
        let evicted_index = self.eviction_algorithm.victim(
            &|index| Rc::strong_count(&self.pool[index]) == 1
        ).ok_or_else(|| Error::from(ErrorKind::StorageFull))?;

        // If this fails, nothing else should run
        let new_page = self.disk_manager.read_page(page_id)?;
        
        self.flush_frame(evicted_index, true).map_err(|err| {
            err.io_error.unwrap_or_else(|| Error::new(
                ErrorKind::WouldBlock, "frame is currently borrowed"
            ))
        })?;
        self.pool_map.remove(&self.pool[evicted_index].page_id);
        self.pool_fsm.insert(evicted_index);
        self.eviction_algorithm.evict(evicted_index);

        // Insert new page 
        self.pool[evicted_index] = Rc::new(PoolElement::new(new_page, page_id)); 
        
        self.eviction_algorithm.cache(evicted_index);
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
impl<T: EvictionAlgorithm> Drop for BufferPoolManager<T>{
    fn drop(&mut self) {
        if let Err(e) = self.flush(){
            eprintln!("buffer pool manager shutdown flush failed {:?}", e)
        }
    }
}

// Unit tests
#[cfg(test)]
mod disk_manager_tests;

#[cfg(test)]
mod buffer_pool_tests; 