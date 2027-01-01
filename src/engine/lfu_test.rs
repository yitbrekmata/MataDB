use super::*;
use std::fs;

// Test helpers

/// Returns an LFU with the given frames cached in order, each at frequency 1.
/// Frame indices must be distinct and below POOL_CAPACITY.
fn lfu_with_frames(indices: &[usize]) -> LfuAlgorithm{
    let mut lfu = LfuAlgorithm::new();

    for &index in indices {
        lfu.cache(index);
    }

    lfu
}

/// Returns every tracked frame in eviction order.
/// Empties the LFU, so only call it at the end of a test.
fn drain_eviction_order(lfu: &mut LfuAlgorithm) -> Vec<usize>{
    let mut order = Vec::new();

    while let Some(index) = lfu.victim(|_| true) {
        lfu.evict(index);
        order.push(index);

        // Fails instead of looping forever if eviction stops removing frames
        assert!(order.len() <= POOL_CAPACITY, "frames were not removed: {:?}", order);
    }

    order
}

fn database_path(test_name: &str) -> std::path::PathBuf{
    std::env::temp_dir().join(format!(
        "{}-{}.db",
        test_name,
        std::process::id()
    ))
}

/// Creates an empty LFU buffer pool backed by a fresh file of zeroed pages.
/// The test name must be unique, and the test must call cleanup when done.
fn setup_pool(test_name: &str, page_count: usize) -> BufferPoolManager<LfuAlgorithm>{
    let filename = database_path(test_name);
    fs::write(&filename, vec![0; page_count * PAGE_SIZE]).unwrap();

    BufferPoolManager::new(filename.to_str().unwrap(), LfuAlgorithm::new())
}

fn cleanup(test_name: &str){
    fs::remove_file(database_path(test_name)).unwrap();
}

/// Fetches pages 0 to POOL_CAPACITY - 1 once each, without keeping any handles.
/// On an empty pool this fills every frame, each at frequency 1.
fn fill_pool(manager: &mut BufferPoolManager<LfuAlgorithm>){
    for page_id in 0..POOL_CAPACITY as u64 {
        manager.fetch_page(page_id).unwrap();
    }
}

// Choosing a victim

#[test]
fn lfu_victim_returns_none_when_empty(){
    let mut lfu = LfuAlgorithm::new();

    let victim = lfu.victim(|_| true);

    assert_eq!(victim, None);
}

#[test]
fn lfu_victim_returns_lowest_frequency_frame(){
    let mut lfu = lfu_with_frames(&[0, 1]);
    lfu.access(0);

    let victim = lfu.victim(|_| true);

    assert_eq!(victim, Some(1));
}

#[test]
fn lfu_victim_breaks_ties_by_oldest_arrival(){
    let mut lfu = lfu_with_frames(&[2, 0, 1]);

    let victim = lfu.victim(|_| true);

    assert_eq!(victim, Some(2));
}

#[test]
fn lfu_tie_order_follows_arrival_in_bucket(){
    let mut lfu = lfu_with_frames(&[0, 1]);

    lfu.access(1);
    lfu.access(0);

    assert_eq!(lfu.victim(|_| true), Some(1));
}

#[test]
fn lfu_victim_skips_pinned_frame(){
    let mut lfu = lfu_with_frames(&[0, 1]);
    let pinned = 0;

    let victim = lfu.victim(|index| index != pinned);

    assert_eq!(victim, Some(1));
}

#[test]
fn lfu_victim_moves_past_fully_pinned_bucket(){
    let mut lfu = lfu_with_frames(&[0, 1, 2]);
    lfu.access(2);
    let pinned = [0, 1];

    let victim = lfu.victim(|index| !pinned.contains(&index));

    assert_eq!(victim, Some(2));
}

#[test]
fn lfu_victim_returns_none_when_every_frame_is_pinned(){
    let mut lfu = lfu_with_frames(&[0, 1]);
    lfu.access(1);

    let victim = lfu.victim(|_| false);

    assert_eq!(victim, None);
}

#[test]
fn lfu_victim_does_not_remove_frame(){
    let mut lfu = lfu_with_frames(&[0, 1]);

    let first_victim = lfu.victim(|_| true);
    let second_victim = lfu.victim(|_| true);

    assert_eq!(first_victim, Some(0));
    assert_eq!(second_victim, Some(0));
}

// Keeping the lists intact

#[test]
fn lfu_evicting_bucket_head_preserves_order(){
    let mut lfu = lfu_with_frames(&[0, 1, 2]);

    lfu.evict(0);

    assert_eq!(lfu.node_mut(1).prev, None);
    assert_eq!(drain_eviction_order(&mut lfu), vec![1, 2]);
}

#[test]
fn lfu_evicting_bucket_middle_preserves_order(){
    let mut lfu = lfu_with_frames(&[0, 1, 2]);

    lfu.evict(1);

    assert_eq!(lfu.node_mut(2).prev, Some(0));
    assert_eq!(drain_eviction_order(&mut lfu), vec![0, 2]);
}

#[test]
fn lfu_evicting_bucket_tail_preserves_order(){
    let mut lfu = lfu_with_frames(&[0, 1, 2]);

    lfu.evict(2);
    lfu.cache(3);

    assert_eq!(drain_eviction_order(&mut lfu), vec![0, 1, 3]);
}

#[test]
fn lfu_emptying_first_bucket_preserves_order(){
    let mut lfu = lfu_with_frames(&[0, 1, 2]);
    lfu.access(0);
    lfu.access(0);
    lfu.access(1);

    lfu.evict(2);

    assert_eq!(lfu.buckets[&2].prev_frequency, None);
    assert_eq!(drain_eviction_order(&mut lfu), vec![1, 0]);
}

#[test]
fn lfu_emptying_middle_bucket_preserves_order(){
    let mut lfu = lfu_with_frames(&[0, 1, 2]);
    lfu.access(0);
    lfu.access(0);
    lfu.access(1);

    lfu.evict(1);

    assert_eq!(lfu.buckets[&3].prev_frequency, Some(1));
    assert_eq!(drain_eviction_order(&mut lfu), vec![2, 0]);
}

#[test]
fn lfu_emptying_last_bucket_preserves_order(){
    let mut lfu = lfu_with_frames(&[0, 1, 2]);
    lfu.access(0);
    lfu.access(0);
    lfu.access(1);

    lfu.evict(0);

    assert_eq!(lfu.buckets[&2].next_frequency, None);
    assert_eq!(drain_eviction_order(&mut lfu), vec![2, 1]);
}

#[test]
fn lfu_access_reuses_existing_bucket(){
    let mut lfu = lfu_with_frames(&[0, 1]);
    lfu.access(1);

    lfu.access(0);

    assert_eq!(lfu.buckets.len(), 1);
    assert_eq!(drain_eviction_order(&mut lfu), vec![1, 0]);
}

#[test]
fn lfu_access_inserts_bucket_into_frequency_gap(){
    let mut lfu = lfu_with_frames(&[0, 1]);
    lfu.access(1);
    lfu.access(1);

    lfu.access(0);

    assert_eq!(lfu.lowest_frequency, Some(2));
    assert_eq!(lfu.buckets[&2].next_frequency, Some(3));
    assert_eq!(lfu.buckets[&3].prev_frequency, Some(2));
    assert_eq!(drain_eviction_order(&mut lfu), vec![0, 1]);
}

#[test]
fn lfu_recached_frame_starts_at_frequency_one(){
    let mut lfu = lfu_with_frames(&[0]);
    lfu.access(0);
    lfu.access(0);
    lfu.access(0);

    lfu.evict(0);
    lfu.cache(0);

    assert_eq!(lfu.node_mut(0).frequency, 1);
}

#[test]
fn lfu_recovers_after_being_emptied(){
    let mut lfu = lfu_with_frames(&[0, 1, 2]);
    lfu.access(0);
    lfu.access(0);
    lfu.access(1);

    lfu.evict(0);
    lfu.evict(1);
    lfu.evict(2);
    lfu.cache(3);

    assert_eq!(lfu.lowest_frequency, Some(1));
    assert_eq!(drain_eviction_order(&mut lfu), vec![3]);
}

#[test]
fn lfu_ignores_untracked_frame(){
    let mut lfu = lfu_with_frames(&[0, 1]);
    let untracked = 2;

    lfu.access(untracked);
    lfu.evict(untracked);

    assert_eq!(drain_eviction_order(&mut lfu), vec![0, 1]);
}

// With BufferPoolManager

#[test]
fn lfu_pool_evicts_least_frequently_fetched_page(){
    let test_name = "lfu_pool_evicts_least_frequently_fetched_page";
    let extra_page = POOL_CAPACITY as u64;
    let oldest_page = 0;
    let cold_page = 5;
    let mut manager = setup_pool(test_name, POOL_CAPACITY + 1);
    fill_pool(&mut manager);
    for page_id in (0..extra_page).filter(|&page_id| page_id != cold_page) {
        manager.fetch_page(page_id).unwrap();
    }

    manager.fetch_page(extra_page).unwrap();

    assert!(!manager.pool_map.contains_key(&cold_page));
    assert!(manager.pool_map.contains_key(&oldest_page));
    assert!(manager.pool_map.contains_key(&extra_page));

    cleanup(test_name);
}

#[test]
fn lfu_pool_keeps_held_page_at_lowest_frequency(){
    let test_name = "lfu_pool_keeps_held_page_at_lowest_frequency";
    let extra_page = POOL_CAPACITY as u64;
    let held_page_id = 0;
    let next_candidate = 1;
    let mut manager = setup_pool(test_name, POOL_CAPACITY + 1);
    fill_pool(&mut manager);
    let held_page = manager.fetch_page(held_page_id).unwrap();
    // Every other page ends up above the held page's frequency of 2
    for page_id in 1..extra_page {
        manager.fetch_page(page_id).unwrap();
        manager.fetch_page(page_id).unwrap();
    }

    manager.fetch_page(extra_page).unwrap();

    let held_frame = manager.pool_map[&held_page_id];
    assert!(Rc::ptr_eq(&held_page, &manager.pool[held_frame]));
    assert!(!manager.pool_map.contains_key(&next_candidate));

    cleanup(test_name);
}

#[test]
fn lfu_pool_preserves_order_after_failed_read(){
    let test_name = "lfu_pool_preserves_order_after_failed_read";
    let missing_page = POOL_CAPACITY as u64;
    let refetched_page = 0;
    let mut manager = setup_pool(test_name, POOL_CAPACITY);
    fill_pool(&mut manager);
    manager.fetch_page(refetched_page).unwrap();
    let mut expected_order: Vec<usize> = (1..missing_page)
        .map(|page_id| manager.pool_map[&page_id])
        .collect();
    expected_order.push(manager.pool_map[&refetched_page]);

    let error = manager.fetch_page(missing_page).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
    assert_eq!(drain_eviction_order(&mut manager.eviction_algorithm), expected_order);

    cleanup(test_name);
}
