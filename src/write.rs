use clap::Parser;
use std::io::{Read, Write, Error, Result, ErrorKind};
use std::fs::{File, OpenOptions};

const DB_FILE : &str = "db.txt"; 


pub fn write_db(key: u64, value: u64, disk : &mut File) -> Result<()>{
    let store = format!("{},{}\n", key, value);
    let store = store.as_bytes();
    let mut written = 0; 

    //let bytes = disk.write(&store[written..]);
    loop{
        let bytes = disk.write(&store[written..]); 

        match bytes{
            Ok(n) => {
                written += n; 
                if written == store.len(){
                    // println!("Write Success: {} = {}", key, value); 
                    break; 
                }
            }
            Err(err) => {
                if err.kind() != ErrorKind::Interrupted{
                    // println!("Write Failed: Non-Interrupt Error Occured"); 
                    break; 
                }
            }
        }
    }

    Ok(())
}
