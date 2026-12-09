import { K3sContainer, type StartedK3sContainer } from "@testcontainers/k3s";

// Ryuk is the helper container of testcontainers that removes what a crashed
// run leaves behind. It mounts the Docker socket, and it does not start on a
// host where SELinux keeps a container from that socket. The cluster is
// stopped in `afterAll`. After a run that was killed, find what is left with
// `docker ps --filter label=axum-1.k8s-e2e=true`.
process.env.TESTCONTAINERS_RYUK_DISABLED ??= "true";

/**
 * The Kubernetes version under test. Its minor version is the one that
 * `pod-security.kubernetes.io/enforce-version` pins in
 * `deploy/k8s/namespace.yaml`.
 */
export const K3S_IMAGE = "rancher/k3s:v1.35.8-k3s1";

/**
 * A k3s container with a cgroup namespace of its own, as k3d makes it.
 *
 * The stock module shares the cgroup namespace of the host and bind-mounts
 * `/sys/fs/cgroup`. On a cgroup v2 host where Docker uses the systemd cgroup
 * driver, the kubelet then kills and recreates each pod sandbox in a loop.
 */
class PrivateCgroupK3sContainer extends K3sContainer {
  constructor(image: string) {
    super(image);
    // The HostConfig type of dockerode has no CgroupnsMode. The stock module
    // sets it the same way.
    (this.hostConfig as { CgroupnsMode?: string }).CgroupnsMode = "private";
    this.hostConfig.Binds = [];
    this.withLabels({ "axum-1.k8s-e2e": "true" });
  }
}

/**
 * Starts a cluster for one test run. The network policy controller of k3s
 * stays on, so a NetworkPolicy is enforced. The ingress controller and the
 * load balancer are off: no test uses them.
 */
export async function startCluster(): Promise<StartedK3sContainer> {
  return new PrivateCgroupK3sContainer(K3S_IMAGE)
    .withCommand(["server", "--disable=traefik", "--disable=servicelb"])
    .withStartupTimeout(180_000)
    .start();
}

export interface Result {
  exitCode: number;
  output: string;
}

/**
 * Runs kubectl inside the k3s container, so the host needs no kubectl and
 * its active context is never used.
 */
export async function kubectl(
  k3s: StartedK3sContainer,
  args: string[],
): Promise<Result> {
  return k3s.exec([
    "kubectl",
    "--kubeconfig=/etc/rancher/k3s/k3s.yaml",
    "--request-timeout=30s",
    ...args,
  ]);
}

/** Like `kubectl`, and throws with the output if the command fails. */
export async function kubectlOk(
  k3s: StartedK3sContainer,
  args: string[],
): Promise<string> {
  const { exitCode, output } = await kubectl(k3s, args);
  if (exitCode !== 0) {
    throw new Error(`kubectl ${args.join(" ")} failed (${exitCode}):\n${output}`);
  }
  return output;
}

/** Runs a command on the host and throws with its output if it fails. */
export async function run(command: string[], cwd: string): Promise<void> {
  const child = Bun.spawn(command, { cwd, stdout: "pipe", stderr: "pipe" });
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ]);
  if (exitCode !== 0) {
    throw new Error(
      `${command.join(" ")} failed (${exitCode}):\n${stdout}${stderr}`,
    );
  }
}
