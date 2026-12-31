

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

const INITIAL_PAGE_VALUE: u8 = 7;
const INCOMPLETE_PAGE_VALUE: u8 = 8;
const MODIFIED_PAGE_VALUE: u8 = 9;
const SECOND_MODIFIED_PAGE_VALUE: u8 = 10;

/// Creates an empty buffer pool backed by a file containing the
/// specified number of complete pages and, optionally, a half-page.
/// All complete pages contain INITIAL_PAGE_VALUE.
fn setup_pool(
    test_name: &str,
    complete_pages: usize,
    incomplete_last_page: bool,
) -> BufferPoolManager {
    let (mut file, manager) = init(test_name);

    file.set_len(0).unwrap();
    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(0)).unwrap();

    for _ in 0..complete_pages {
        file.write_all(&[INITIAL_PAGE_VALUE; PAGE_SIZE]).unwrap();
    }

    if incomplete_last_page {
        file.write_all(&[INCOMPLETE_PAGE_VALUE; PAGE_SIZE / 2]).unwrap();
    }

    drop(file);
    manager
}

/// Fetches consecutive pages starting at page 0 without retaining
/// any external handles to them.
fn cache_unpinned_pages(manager: &mut BufferPoolManager, count: usize) {
    for id in 0..count as u64 {
        drop(manager.fetch_page(id).unwrap());
    }
}

/// Verifies that a failed fetch returns the expected error without
/// altering the pool's metadata or preventing subsequent valid fetches.
fn assert_failed_fetch_preserves_pool(
    manager: &mut BufferPoolManager,
    requested_page_id: u64,
    expected_error: ErrorKind,
    cached_pages: usize,
) {
    let original_map = manager.pool_map.clone();
    let original_free_frames = manager.pool_fsm.clone();
    let original_eviction_queue = manager.eviction_algorithm.list.clone();

    let error = manager.fetch_page(requested_page_id).unwrap_err();

    assert_eq!(error.kind(), expected_error);
    assert_eq!(manager.pool_map, original_map);
    assert_eq!(manager.pool_fsm, original_free_frames);
    assert_eq!(manager.eviction_algorithm.list, original_eviction_queue);

    for id in 0..=cached_pages as u64 {
        let page = manager.fetch_page(id).unwrap();
        assert_eq!(*page.read(), [INITIAL_PAGE_VALUE; PAGE_SIZE]);
    }
}

#[test]
fn flush_persists_unborrowed_dirty_pages_when_another_page_is_borrowed() {
    let test_name = "partial_flush";
    let mut manager = setup_pool(test_name, 2, false);

    let borrowed_page = manager.fetch_page(0).unwrap();
    let unborrowed_page = manager.fetch_page(1).unwrap();

    let mut guard = borrowed_page.write();
    guard.fill(MODIFIED_PAGE_VALUE);
    unborrowed_page.write().fill(SECOND_MODIFIED_PAGE_VALUE);

    let error = manager.flush().unwrap_err();

    assert!(error.blocked_by_borrow);
    assert!(error.io_error.is_none());
    assert!(*borrowed_page.dirty.borrow());
    assert!(!*unborrowed_page.dirty.borrow());

    let persisted_page = manager.disk_manager.read_page(1).unwrap();
    assert_eq!(persisted_page, [SECOND_MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    drop(guard);
    drop(manager);
    cleanup(test_name);
}

#[test]
fn flush_retries_dirty_page_after_borrow_is_released() {
    let test_name = "flush_retry";
    let mut manager = setup_pool(test_name, 1, false);

    let page = manager.fetch_page(0).unwrap();
    let mut guard = page.write();
    guard.fill(MODIFIED_PAGE_VALUE);

    let error = manager.flush().unwrap_err();
    assert!(error.blocked_by_borrow);

    drop(guard);
    manager.flush().unwrap();

    assert!(!*page.dirty.borrow());

    let persisted_page = manager.disk_manager.read_page(0).unwrap();
    assert_eq!(persisted_page, [MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    drop(manager);
    cleanup(test_name);
}

#[test]
fn flush_frame_skips_clean_borrowed_page() {
    let test_name = "flush_clean_frame";
    let mut manager = setup_pool(test_name, 1, false);

    let page = manager.fetch_page(0).unwrap();
    let frame_index = manager.pool_map[&0];

    manager.disk_manager.file = File::open(&manager.filename).unwrap();
    let guard = page.read();

    let result = manager.flush_frame(frame_index, true);

    assert!(result.is_ok());
    assert!(!*page.dirty.borrow());

    drop(guard);
    drop(manager);
    cleanup(test_name);
}

#[test]
fn flush_frame_preserves_dirty_page_on_write_failure() {
    let test_name = "flush_frame_failure";
    let mut manager = setup_pool(test_name, 1, false);

    let page = manager.fetch_page(0).unwrap();
    let frame_index = manager.pool_map[&0];

    page.write().fill(MODIFIED_PAGE_VALUE);
    manager.disk_manager.file = File::open(&manager.filename).unwrap();

    let error = manager.flush_frame(frame_index, true).unwrap_err();

    assert!(error.io_error.is_some());
    assert!(!error.blocked_by_borrow);
    assert!(*page.dirty.borrow());
    assert_eq!(*page.read(), [MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    manager.disk_manager = DiskManager::new(&manager.filename).unwrap();

    drop(manager);
    cleanup(test_name);
}

#[test]
fn flush_frame_retries_failed_write_successfully() {
    let test_name = "flush_frame_retry";
    let mut manager = setup_pool(test_name, 1, false);

    let page = manager.fetch_page(0).unwrap();
    let frame_index = manager.pool_map[&0];

    page.write().fill(MODIFIED_PAGE_VALUE);
    manager.disk_manager.file = File::open(&manager.filename).unwrap();

    assert!(manager.flush_frame(frame_index, true).is_err());

    manager.disk_manager = DiskManager::new(&manager.filename).unwrap();
    manager.flush_frame(frame_index, true).unwrap();

    assert!(!*page.dirty.borrow());

    let persisted_page = manager.disk_manager.read_page(0).unwrap();
    assert_eq!(persisted_page, [MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    drop(manager);
    cleanup(test_name);
}

#[test]
fn dirty_eviction_persists_page_before_shutdown() {
    let test_name = "dirty_eviction";
    let mut manager = setup_pool(test_name, POOL_CAPACITY + 1, false);

    let page = manager.fetch_page(0).unwrap();
    page.write().fill(MODIFIED_PAGE_VALUE);
    drop(page);

    for id in 1..=POOL_CAPACITY as u64 {
        drop(manager.fetch_page(id).unwrap());
    }

    assert!(!manager.pool_map.contains_key(&0));

    let persisted_page = manager.disk_manager.read_page(0).unwrap();
    assert_eq!(persisted_page, [MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    let reloaded_page = manager.fetch_page(0).unwrap();
    assert_eq!(*reloaded_page.read(), [MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    drop(reloaded_page);
    drop(manager);
    cleanup(test_name);
}

#[test]
fn failed_eviction_preserves_pool_state_and_dirty_page() {
    let test_name = "failed_eviction";
    let mut manager = setup_pool(test_name, POOL_CAPACITY + 1, false);

    let page = manager.fetch_page(0).unwrap();
    page.write().fill(MODIFIED_PAGE_VALUE);
    drop(page);

    for id in 1..POOL_CAPACITY as u64 {
        drop(manager.fetch_page(id).unwrap());
    }

    let original_map = manager.pool_map.clone();
    let original_free_frames = manager.pool_fsm.clone();
    let original_eviction_queue = manager.eviction_algorithm.list.clone();

    manager.disk_manager.file = File::open(&manager.filename).unwrap();

    let result = manager.fetch_page(POOL_CAPACITY as u64);

    assert!(result.is_err());
    assert_eq!(manager.pool_map, original_map);
    assert_eq!(manager.pool_fsm, original_free_frames);
    assert_eq!(manager.eviction_algorithm.list, original_eviction_queue);

    let page = manager.fetch_page(0).unwrap();
    assert!(*page.dirty.borrow());
    assert_eq!(*page.read(), [MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    manager.disk_manager = DiskManager::new(&manager.filename).unwrap();

    drop(page);
    drop(manager);
    cleanup(test_name);
}

#[test]
fn eviction_retries_failed_write_successfully() {
    let test_name = "eviction_retry";
    let mut manager = setup_pool(test_name, POOL_CAPACITY + 1, false);

    let page = manager.fetch_page(0).unwrap();
    page.write().fill(MODIFIED_PAGE_VALUE);
    drop(page);

    for id in 1..POOL_CAPACITY as u64 {
        drop(manager.fetch_page(id).unwrap());
    }

    let requested_page_id = POOL_CAPACITY as u64;

    manager.disk_manager.file = File::open(&manager.filename).unwrap();
    assert!(manager.fetch_page(requested_page_id).is_err());

    manager.disk_manager = DiskManager::new(&manager.filename).unwrap();

    drop(manager.fetch_page(requested_page_id).unwrap());

    assert!(!manager.pool_map.contains_key(&0));

    let persisted_page = manager.disk_manager.read_page(0).unwrap();
    assert_eq!(persisted_page, [MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    drop(manager);
    cleanup(test_name);
}

#[test]
fn fetching_nonexistent_page_preserves_partially_filled_pool() {
    let test_name = "nonexistent_page_partial_pool";
    let mut manager = setup_pool(test_name, 2, false);

    cache_unpinned_pages(&mut manager, 1);

    assert_failed_fetch_preserves_pool(
        &mut manager,
        2,
        ErrorKind::UnexpectedEof,
        1,
    );

    drop(manager);
    cleanup(test_name);
}

#[test]
fn fetching_nonexistent_page_preserves_full_pool() {
    let test_name = "nonexistent_page_full_pool";
    let complete_pages = POOL_CAPACITY + 1;
    let mut manager = setup_pool(test_name, complete_pages, false);

    cache_unpinned_pages(&mut manager, POOL_CAPACITY);

    assert_failed_fetch_preserves_pool(
        &mut manager,
        complete_pages as u64,
        ErrorKind::UnexpectedEof,
        POOL_CAPACITY,
    );

    drop(manager);
    cleanup(test_name);
}

#[test]
fn fetching_incomplete_page_preserves_partially_filled_pool() {
    let test_name = "incomplete_page_partial_pool";
    let mut manager = setup_pool(test_name, 2, true);

    cache_unpinned_pages(&mut manager, 1);

    assert_failed_fetch_preserves_pool(
        &mut manager,
        2,
        ErrorKind::UnexpectedEof,
        1,
    );

    drop(manager);
    cleanup(test_name);
}

#[test]
fn fetching_incomplete_page_preserves_full_pool() {
    let test_name = "incomplete_page_full_pool";
    let complete_pages = POOL_CAPACITY + 1;
    let mut manager = setup_pool(test_name, complete_pages, true);

    cache_unpinned_pages(&mut manager, POOL_CAPACITY);

    assert_failed_fetch_preserves_pool(
        &mut manager,
        complete_pages as u64,
        ErrorKind::UnexpectedEof,
        POOL_CAPACITY,
    );

    drop(manager);
    cleanup(test_name);
}

#[test]
fn fetching_unseekable_page_preserves_partially_filled_pool() {
    let test_name = "unseekable_page_partial_pool";
    let mut manager = setup_pool(test_name, 2, false);

    cache_unpinned_pages(&mut manager, 1);

    let unseekable_page_id = u64::MAX / PAGE_SIZE as u64 + 1;

    assert_failed_fetch_preserves_pool(
        &mut manager,
        unseekable_page_id,
        ErrorKind::NotSeekable,
        1,
    );

    drop(manager);
    cleanup(test_name);
}

#[test]
fn fetching_unseekable_page_preserves_full_pool() {
    let test_name = "unseekable_page_full_pool";
    let mut manager = setup_pool(test_name, POOL_CAPACITY + 1, false);

    cache_unpinned_pages(&mut manager, POOL_CAPACITY);

    let unseekable_page_id = u64::MAX / PAGE_SIZE as u64 + 1;

    assert_failed_fetch_preserves_pool(
        &mut manager,
        unseekable_page_id,
        ErrorKind::NotSeekable,
        POOL_CAPACITY,
    );

    drop(manager);
    cleanup(test_name);
}

#[test]
fn repeated_fetch_returns_shared_page_when_pool_is_pinned() {
    let test_name = "repeated_fetch";
    let mut manager = setup_pool(test_name, POOL_CAPACITY, false);

    let mut pinned_pages = Vec::new();

    for id in 0..POOL_CAPACITY as u64 {
        pinned_pages.push(manager.fetch_page(id).unwrap());
    }

    let cached_page = manager.fetch_page(0).unwrap();

    assert!(Rc::ptr_eq(&pinned_pages[0], &cached_page));
    assert_eq!(manager.pool_map.len(), POOL_CAPACITY);
    assert!(manager.pool_fsm.is_empty());
    assert_eq!(manager.eviction_algorithm.size(), POOL_CAPACITY);

    drop(cached_page);
    drop(pinned_pages);
    drop(manager);
    cleanup(test_name);
}

#[test]
fn repeated_fetch_observes_mutations_through_shared_handles() {
    let test_name = "shared_page_mutations";
    let mut manager = setup_pool(test_name, 1, false);

    let first_handle = manager.fetch_page(0).unwrap();
    let second_handle = manager.fetch_page(0).unwrap();

    second_handle.write().fill(MODIFIED_PAGE_VALUE);

    assert_eq!(*first_handle.read(), [MODIFIED_PAGE_VALUE; PAGE_SIZE]);

    drop(first_handle);
    drop(second_handle);
    drop(manager);
    cleanup(test_name);
}

#[test]
fn eviction_requires_all_external_handles_to_be_released() {
    let test_name = "release_pins";
    let mut manager = setup_pool(test_name, POOL_CAPACITY + 1, false);

    let mut pinned_pages = Vec::new();

    for id in 0..POOL_CAPACITY as u64 {
        pinned_pages.push(manager.fetch_page(id).unwrap());
    }

    let remaining_handle = pinned_pages[1].clone();
    drop(pinned_pages.remove(1));

    let requested_page_id = POOL_CAPACITY as u64;
    let error = manager.fetch_page(requested_page_id).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::StorageFull);

    drop(remaining_handle);

    let fetched_page = manager.fetch_page(requested_page_id).unwrap();

    assert!(!manager.pool_map.contains_key(&1));
    assert_eq!(*fetched_page.read(), [INITIAL_PAGE_VALUE; PAGE_SIZE]);

    drop(fetched_page);
    drop(pinned_pages);
    drop(manager);
    cleanup(test_name);
}

#[test]
fn eviction_preserves_pinned_pages() {
    let test_name = "preserve_pinned_pages";
    let mut manager = setup_pool(test_name, POOL_CAPACITY + 1, false);

    let mut pinned_pages = Vec::new();

    for id in 0..POOL_CAPACITY as u64 {
        let page = manager.fetch_page(id).unwrap();
        pinned_pages.push((id, page));
    }

    let (unpinned_page_id, unpinned_page) = pinned_pages.remove(1);
    drop(unpinned_page);

    let requested_page_id = POOL_CAPACITY as u64;
    drop(manager.fetch_page(requested_page_id).unwrap());

    assert!(!manager.pool_map.contains_key(&unpinned_page_id));

    for (id, original_page) in &pinned_pages {
        let fetched_page = manager.fetch_page(*id).unwrap();

        assert!(Rc::ptr_eq(original_page, &fetched_page));
        assert_eq!(*fetched_page.read(), [INITIAL_PAGE_VALUE; PAGE_SIZE]);
    }

    drop(pinned_pages);
    drop(manager);
    cleanup(test_name);
}

#[test]
fn shutdown_persists_unpinned_dirty_pages() {
    let test_name = "shutdown_unpinned";
    let mut manager = setup_pool(test_name, 4, false);

    let dirty_page_values = [
        MODIFIED_PAGE_VALUE,
        SECOND_MODIFIED_PAGE_VALUE,
        11,
    ];

    for (id, value) in dirty_page_values.iter().enumerate() {
        let page = manager.fetch_page(id as u64).unwrap();
        page.write().fill(*value);
    }

    let filename = manager.filename.clone();

    drop(manager);

    let mut disk = DiskManager::new(&filename).unwrap();

    for (id, value) in dirty_page_values.iter().enumerate() {
        let persisted_page = disk.read_page(id as u64).unwrap();
        assert_eq!(persisted_page, [*value; PAGE_SIZE]);
    }

    assert_eq!(disk.read_page(3).unwrap(), [INITIAL_PAGE_VALUE; PAGE_SIZE]);

    drop(disk);
    cleanup(test_name);
}

#[test]
fn shutdown_persists_pinned_dirty_pages() {
    let test_name = "shutdown_pinned";
    let mut manager = setup_pool(test_name, 4, false);

    let dirty_page_values = [
        MODIFIED_PAGE_VALUE,
        SECOND_MODIFIED_PAGE_VALUE,
        11,
    ];

    let mut pinned_pages = Vec::new();

    for (id, value) in dirty_page_values.iter().enumerate() {
        let page = manager.fetch_page(id as u64).unwrap();
        page.write().fill(*value);
        pinned_pages.push(page);
    }

    let filename = manager.filename.clone();

    drop(manager);

    let mut disk = DiskManager::new(&filename).unwrap();

    for (id, value) in dirty_page_values.iter().enumerate() {
        let persisted_page = disk.read_page(id as u64).unwrap();
        assert_eq!(persisted_page, [*value; PAGE_SIZE]);
    }

    assert_eq!(disk.read_page(3).unwrap(), [INITIAL_PAGE_VALUE; PAGE_SIZE]);

    drop(pinned_pages);
    drop(disk);
    cleanup(test_name);
}

