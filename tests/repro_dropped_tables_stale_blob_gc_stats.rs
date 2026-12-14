use lsm_tree::{
    config::CompressionPolicy, AbstractTree, CompressionType, Config, KvSeparationOptions, SeqNo,
    SequenceNumberCounter,
};

/// Regression repro for Version::with_dropped_tables leaving stale gc_stats
/// entries after pruning dead blob files.
///
/// Sequence:
/// 1. Open a BlobTree, insert a large value (blob_file_id = 0), flush.
/// 2. Call drop_range covering the flushed table -> table is dropped,
///    blob_file 0 is pruned from value_log, but gc_stats STILL retains
///    blob_file_id = 0 marked 100% dead.
/// 3. Reopen the BlobTree -> blob_file_id_counter resets to 0 because
///    blob_files is empty.
/// 4. Insert a new live large value -> written to reused blob_file_id = 0,
///    which collides with the stale gc_stats[0] entry!
/// 5. Run major_compact -> blob_file 0 is mistakenly considered dead and
///    deleted while the live table still points to it.
/// 6. Reading the live key panics: "value handle ... did not match any blob - this is a bug".
#[test]
fn repro_drop_range_stale_blob_gc_stats_deletes_live_blob_after_reopen() -> lsm_tree::Result<()> {
    let dir = tempfile::tempdir()?;

    let open = |seq: u64| {
        let s = SequenceNumberCounter::new(seq);
        let v = SequenceNumberCounter::new(seq);
        Config::new(dir.path(), s, v)
            .data_block_compression_policy(CompressionPolicy::all(CompressionType::None))
            .with_kv_separation(Some(
                KvSeparationOptions::default()
                    .compression(CompressionType::None)
                    .separation_threshold(32)
                    .file_target_size(256)
                    .staleness_threshold(0.1)
                    .age_cutoff(0.1),
            ))
            .open()
    };

    // Phase 1: create blob_file 0, flush, then drop its table via drop_range.
    {
        let tree = open(1)?;
        tree.insert("a/00", vec![b'A'; 260], 1);
        tree.flush_active_memtable(0)?;
        assert_eq!(1, tree.blob_file_count());

        tree.drop_range("a/00"..="a/99")?;
        assert_eq!(0, tree.table_count());
        assert_eq!(0, tree.blob_file_count());
    }

    // Phase 2: reopen, insert a new live blob value (reuses blob_file_id 0),
    // compact, and read back the live key.
    {
        let tree = open(10)?;
        let expected = vec![b'B'; 260];
        tree.insert("b/00", expected.clone(), 10);
        tree.flush_active_memtable(0)?;
        assert_eq!(1, tree.blob_file_count());

        tree.major_compact(1024, 0)?;

        // Live key "b/00" MUST still be readable and intact!
        let got = tree.get("b/00", SeqNo::MAX)?;
        assert_eq!(Some(expected.as_slice()), got.as_deref());
    }

    Ok(())
}

