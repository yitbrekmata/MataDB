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

    pub fn read_page(&mut self, page_id: usize) -> Result<Page>{
        let mut buffer = [0; PAGE_SIZE];

        let offset = page_id * PAGE_SIZE; 
        self.file.seek(SeekFrom::Start(offset as u64))?;
        
        let mut bytes = 0; 
        while bytes < PAGE_SIZE{
            let n = self.file.read(&mut buffer[bytes..])?; 
            if n == 0{
                return Err(Error::from(ErrorKind::UnexpectedEof)); 
            }
            bytes += n as usize;
        }
        
        Ok(buffer)
    }

    pub fn write_page(&mut self, page: &Page, page_id: usize) -> Result<()>{        
        let offset = page_id * PAGE_SIZE; 
        self.file.seek(SeekFrom::Start(offset as u64))?; 

        let mut bytes = 0;
        while bytes < PAGE_SIZE{
            let n = self.file.write(&page[bytes..])?; 
            if n == 0{
                return Err(Error::from(ErrorKind::WriteZero));
            }
            bytes += n as usize;
        }

        Ok(())
    }
}

// Unit tests
#[cfg(test)]
mod disk_manager_tests{
    use super::*; 
    
    #[test]
    fn reads_correct_page(){

        let mut page: [u8; 4096] = [5; PAGE_SIZE];
        {
            let mut file = OpenOptions::new().create(true).write(true).open("disk_manager.txt").unwrap();
            file.write(&mut page);
            file.flush(); 
        }

        let mut manager = DiskManager::new("disk_manager.txt").unwrap();
        let read_page = manager.read_page(0).unwrap();

        assert_eq!(read_page, page);
    }

    #[test]
    fn writes_correct_page(){
        let mut page = [5; PAGE_SIZE];
        {
            let mut manager = DiskManager::new("disk_manager.txt").unwrap();
            manager.write_page(&mut page, 0).unwrap(); 
        }

        let mut file = OpenOptions::new().create(true).read(true).write(true).open("disk_manager.txt").unwrap(); 
        let mut buf = [0; PAGE_SIZE];
        file.read(&mut buf).unwrap();
        
        assert_eq!(buf, page);
    }
}