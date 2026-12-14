use lsm_tree::{
    config::{BlockSizePolicy, CompressionPolicy, PinningPolicy},
    AbstractTree, CompressionType, Config, Guard, SeqNo, SequenceNumberCounter,
};

/// Regression repro: when a table's volatile index block fails to load
/// (e.g., disk bit-rot / checksum mismatch or I/O error), VolatileBlockIndex::Iter
/// and Merger never fuse on error, causing forward and reverse iteration to
/// re-open and re-read the exact same failing block in an infinite loop.
#[test]
fn repro_corrupt_volatile_index_block_iterator_terminates() -> lsm_tree::Result<()> {
    let dir = tempfile::tempdir()?;

    let open = || {
        Config::new(
            dir.path(),
            SequenceNumberCounter::default(),
            SequenceNumberCounter::default(),
        )
        .data_block_size_policy(BlockSizePolicy::all(128))
        .data_block_compression_policy(CompressionPolicy::all(CompressionType::None))
        .index_block_compression_policy(CompressionPolicy::all(CompressionType::None))
        // Unpinned full index -> VolatileBlockIndex (loaded lazily on iteration)
        .index_block_pinning_policy(PinningPolicy::all(false))
        .index_block_partitioning_policy(PinningPolicy::all(false))
        .open()
    };

    {
        let tree = open()?;
        for i in 0..20u32 {
            tree.insert(
                format!("k{i:03}"),
                format!("val-{i:03}-padding-bytes"),
                u64::from(i),
            );
        }
        tree.flush_active_memtable(0)?;
        assert_eq!(1, tree.table_count());
    }

    // Reopen cleanly (only reads table trailer/metadata, not the unpinned volatile index block).
    let tree = open()?;

    // Simulate bit-rot across the on-disk table file before lazy index block load.
    let table_path = std::fs::read_dir(dir.path().join("tables"))?
        .next()
        .expect("table file should exist")?
        .path();
    let mut data = std::fs::read(&table_path)?;
    for b in &mut data {
        *b ^= 0xFF;
    }
    std::fs::write(&table_path, &data)?;

    // Forward iteration MUST terminate after reporting the error (not yield Err infinitely).
    let mut fwd_steps = 0usize;
    let mut saw_err = false;
    for item in tree.iter(SeqNo::MAX, None).take(100) {
        fwd_steps += 1;
        if item.into_inner().is_err() {
            saw_err = true;
        }
    }
    assert!(saw_err, "corrupted index block should produce an error");
    assert!(
        fwd_steps < 100,
        "forward iterator entered an infinite loop on corrupt index block (still yielding after {fwd_steps} steps)"
    );

    // Reverse iteration MUST also terminate after reporting the error.
    let mut rev_steps = 0usize;
    let mut rev_saw_err = false;
    for item in tree.iter(SeqNo::MAX, None).rev().take(100) {
        rev_steps += 1;
        if item.into_inner().is_err() {
            rev_saw_err = true;
        }
    }
    assert!(rev_saw_err, "corrupted index block should produce an error in rev()");
    assert!(
        rev_steps < 100,
        "reverse iterator entered an infinite loop on corrupt index block (still yielding after {rev_steps} steps)"
    );

    Ok(())
}

