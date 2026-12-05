# -*- coding: utf-8 -*-
"""分片并发：不同路径互不影响；同一路径抢写要报错。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

assert "fn concurrent_paths_do_not_interfere" not in src

src = src.replace(
    '''    #[test]
    fn resume_state_is_bound_to_the_file_hash() {''',
    '''    #[test]
    fn concurrent_paths_do_not_interfere() {
        let a = tmp("p-a.bin");
        let b = tmp("p-b.bin");
        clean(&a);
        clean(&b);

        let da = b"aaaa-part1-part2";
        let db = b"bbbb-part1-part2";
        let sa = nexus_protocol::sha256_hex(da);
        let sb = nexus_protocol::sha256_hex(db);

        // 交错写入两条传输
        assert_eq!(write_chunk(&a, 0, 2, &sa, b"aaaa-part1-").unwrap().0, 1);
        assert_eq!(write_chunk(&b, 0, 2, &sb, b"bbbb-part1-").unwrap().0, 1);
        assert_eq!(write_chunk(&a, 1, 2, &sa, b"part2").unwrap().0, 2);
        assert_eq!(write_chunk(&b, 1, 2, &sb, b"part2").unwrap().0, 2);

        assert_eq!(std::fs::read(&a).unwrap(), da);
        assert_eq!(std::fs::read(&b).unwrap(), db);
        clean(&a);
        clean(&b);
    }

    #[test]
    fn same_path_from_two_transfers_is_refused() {
        let p = tmp("p-busy.bin");
        clean(&p);
        let first = b"first-file-content";
        let second = b"second-file-content";
        write_chunk(&p, 0, 2, &nexus_protocol::sha256_hex(first), b"first-").unwrap();

        // 另一条传输想写同一个路径：必须明确报错，而不是把第一条踩坏
        let err = write_chunk(&p, 0, 2, &nexus_protocol::sha256_hex(second), b"second").unwrap_err();
        assert!(err.to_string().contains("正在被另一条传输写入"), "{err}");
        assert!(!std::path::Path::new(&p).exists(), "第一条还没写完，不该产出成品");
        clean(&p);
    }

    #[test]
    fn resume_state_is_bound_to_the_file_hash() {''',
    1,
)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
