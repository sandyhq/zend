# a_kill_mid_save_loses_and_doubles_nothing flakes on a fixed 40 ms sleep

Kind: bug · Found: 2026-12-01, Projects view zen check (promise 13)

crates/engine/src/chat_persistence.rs:930 panics "round 0: nothing saved in 40 ms" under server load. Alone it failed 2 of 5 runs at fae1538c, unchanged code. Wanted: wait for the child's first save with a deadline, not a fixed sleep.
