/**
 * Add a machine's Docker path (#1863): what to do for a daemon that runs in a container. A
 * container has no systemd user manager and no SSH server, so nothing here sets a machine up
 * over SSH. The daemon listens on its proxy socket, a TLS sidecar (Tailscale or Caddy) is the
 * only way in, and this computer reaches it as a saved HTTPS connection with a credential the
 * container issued. The dialog opens the HTTPS connection form beside these steps.
 */
import type { JSX } from "react";
import { Button, Text, textClass } from "../ui/index.js";

export function DockerMachineSteps({ done }: { done(this: void): void }): JSX.Element {
  return (
    <section className="orrery-connection-stack" aria-labelledby="daemon-docker-title">
      <h3 id="daemon-docker-title" className={textClass("label-strong")}>
        Running in Docker
      </h3>
      <Text style="caption" as="p">
        A daemon in a container is reached over HTTPS through a sidecar that terminates TLS in front of its proxy
        socket: Tailscale for a machine name on your tailnet, or Caddy with your own certificate. The daemon container
        publishes no port, and Orrery does not set it up over SSH.
      </Text>
      <ol aria-label="Docker steps">
        <li>
          <Text style="caption" as="span">
            Start the daemon container with{" "}
            <span className={textClass("mono-id")}>orrery serve --proxy-socket &lt;socket&gt;</span> and a TLS sidecar
            that shares the socket&apos;s directory, runs as root or as the daemon&apos;s user, and is reachable only
            from the network you mean to serve.
          </Text>
        </li>
        <li>
          <Text style="caption" as="span">
            Issue a credential for this computer and save it to a file:{" "}
            <span className={textClass("mono-id")}>
              docker exec &lt;container&gt; orrery auth issue &lt;name&gt; --preset client --expires-at &lt;date&gt;
            </span>
          </Text>
        </li>
        <li>
          <Text style="caption" as="span">
            Save an HTTPS connection below with the sidecar&apos;s https:// address, then use Import credential… and
            Connect.
          </Text>
        </li>
      </ol>
      <div className="orrery-dialog__actions">
        <Button size="sm" onClick={done}>
          Close Docker steps
        </Button>
      </div>
    </section>
  );
}
