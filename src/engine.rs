use std::io::{SeekFrom, Read, Write, Seek, Result, Error, ErrorKind};
use std::fs::{File, OpenOptions};

const PAGE_SIZE: usize = 4096; 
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
