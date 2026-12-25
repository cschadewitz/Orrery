/**
 * The Orrery CLI as one bundled file, for the memory benchmark's self-test: the harness starts a
 * real `orrery serve` process for every run, and the ordinary test suite has no built CLI to start.
 * The bundle lives outside the repository, so the release version comes from the test rather
 * than from a manifest found relative to this file (see packages/cli/src/version.ts).
 */
Reflect.set(globalThis, "__ORRERY_VERSION__", process.env.ORRERY_MEMORY_BENCH_TEST_VERSION ?? "0.0.0-self-test");
const { main } = await import("../../../../packages/cli/src/main.ts");
process.exitCode = await main(process.argv.slice(2), { program: true });
