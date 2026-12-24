use clap::Parser;
use std::io::{Read, Write, Error, Result, ErrorKind};
use std::fs::{File, OpenOptions};
use mdb::read::read_db; 
use mdb::write::write_db; 
use std::time::{Instant, Duration};

const DB_FILE : &str = "db.txt"; 


#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Arg {

    #[arg(short, long)]
    write_count: u64,

    #[arg(short, long)]
    read_count: u64,
    
    #[arg(long, hide = true)]
    bench: bool,
}

fn analyze_timestamps(label: &str, timestamps: Vec<Duration>){
    let total: Duration = timestamps.iter().sum(); 
    let avg = total / timestamps.len() as u32;

    println!("Average {} Latency = {:?}", label, avg); 
}

fn main(){
    let args = Arg::parse(); 
    let mut disk = OpenOptions::new()
        .write(true)
        .append(true)
        .open("db.txt").unwrap();

    let mut key = 10; 
    let mut value = 10; 

    let mut write_timestamps = Vec::new(); 

    for i in 0..args.write_count{
        let s = Instant::now();
        write_db(key + i, value + i, &mut disk); 
        write_timestamps.push(s.elapsed());
    }

    // let mut read_timestamps = Vec::new(); 
    // let mut disk = OpenOptions::new().read(true).open("db.txt").unwrap(); 
    // for i in 0..args.read_count{
    //     let s = Instant::now();
    //     read_db(key+ i, &mut disk); 
    //     read_timestamps.push(s.elapsed()); 
    // }
    
    analyze_timestamps("Write", write_timestamps);
    // analyze_timestamps("Read", read_timestamps);
}