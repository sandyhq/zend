# A held recording that ends before op("lock") lands leaves live set

Found by the settle child (d4ce0a14), 2026-12-01, by reading. If a held recording ends before the composer's op("lock") reaches the host, Rust lock() refuses ("Nothing is being dictated"), the state turns "final" while `live` is set in dictation.luau, nothing is pasted, and `live` stays until the next begin. The journal stays offered at the next start, so no words are lost; the person sees nothing happen.

Check: an it test that stops a tapped recording in the frame before its lock op is handled, then asserts the words land (or the recording is offered) without a second start.
