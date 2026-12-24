use clap::Parser;
use std::io::{BufRead, BufReader, Read, Write, Result, Error, ErrorKind};
use std::fs::{File, OpenOptions};

const DB_FILE : &str = "db.txt"; 

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct ReadArgs {
    /// Number of times to greet
    #[arg(short, long)]
    key: u64
}

pub fn read_db(key: u64, disk: &mut File) -> Result<()>{
    let mut reader = BufReader::new(disk);

    let mut buf = String::new(); 
    
    while let Ok(n) = reader.read_line(&mut buf){
        if n == 0{
            //println!("Reached EOF: {} not found", key); 
            break; 
        }

        let tokens: Vec<&str> = buf.split(',').collect(); 
        if tokens[0].parse::<u64>().unwrap() == key{
            //println!("{} = {}", key, tokens[1]); 
            break; 
        }

        buf.clear();
    }

    Ok(())
}