// The image's HEALTHCHECK (#1859): the daemon's unauthenticated `GET /health`, asked with the
// bundle's own Node (the image has no curl). Healthy only on 200 with `{"ok": true}`.
const port = process.env.ORRERY_DOCKER_PORT || "6722";
const controller = new AbortController();
const timer = setTimeout(() => controller.abort(), 4000);
try {
  const response = await fetch(`http://127.0.0.1:${port}/health`, { signal: controller.signal });
  const body = await response.json();
  if (response.status !== 200 || body?.ok !== true) throw new Error(`status ${response.status}`);
} catch (error) {
  console.error(`orrery health: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
} finally {
  clearTimeout(timer);
}
