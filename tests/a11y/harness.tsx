// Starts the real app against the fake core in ./mock.ts. Used only by `npm run test:a11y`.
import { mockIPC } from "@tauri-apps/api/mocks";
import { handler } from "./mock";

// Events (run:state, run:log) are mocked too, so the mock core can push them like the real one.
mockIPC(handler, { shouldMockEvents: true });
await import("../../src/main");
