# Remove the upstream edge and everything else unused

Found 2026-11-29: edge is a non-goal, but edge/ exists and docs/features.md describes the relay for the QR phone link.

Owner, 2026-11-29: "i want everything removed we dont use. the client server worker mobile system is still needed, edge is from the upstream and i dont like it."

Keep: the client/server link (peer link), Podman workers, the mobile apps (phone link v=2 drives the desktop directly).
Remove: edge/ (Cloudflare Worker, 221 files, 53,700 lines, used by no Rust build, test or CI job), the client code that talks to an edge (sign-in, sync, cloud chats, relay; 40+ files in crates/ and apps/, default URL https://edge.zend.invalid, so dormant today), v=1 relay codes, and the doc mentions (apps/card-web, apps/ios/README.md, ARCHITECTURE.md, docs/features.md).
Also: find other unused upstream parts (apps/card-web, apps/landing, apps/www-redirect, apps/ios?) and list them before deleting.

Risk: touches public API and makes upstream merges harder; likely several generations. Measured by the agent 2026-11-29 (file counts, DEFAULT_EDGE_URL in crates/cli/src/env.rs:5, apps/zgx/src/phone_link.rs).
