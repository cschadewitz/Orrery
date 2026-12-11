// The image's HEALTHCHECK (#1859): the daemon's unauthenticated `GET /health`, asked with the
// bundle's own Node (the image has no curl). Healthy only on 200 with `{"ok": true}`. It asks
// the port ORRERY_DOCKER_PORT names, the one the entrypoint serves on: change the port there, not
// with `serve --port`.
const port = process.env.ORRERY_DOCKER_PORT || "6722";
const controller = new AbortController();
const timer = setTimeout(() => controller.abort(), 4000);
try {
  const response = await fetch(`http://127.0.0.1:${port}/health`, { signal: controller.signal });
  if (response.status !== 200) throw new Error(`status ${response.status}`);
  const body = await response.json();
  if (body?.ok !== true) throw new Error(`status 200 without {"ok": true}`);
} catch (error) {
  console.error(`orrery health: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
} finally {
  clearTimeout(timer);
}
