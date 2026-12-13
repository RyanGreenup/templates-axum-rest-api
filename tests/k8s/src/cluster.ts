import { K3sContainer, type StartedK3sContainer } from "@testcontainers/k3s";

// Ryuk is the helper container of testcontainers that removes what a crashed
// run leaves behind. It mounts the Docker socket, and it does not start on a
// host where SELinux keeps a container from that socket. The cluster is
// stopped in `afterAll`. After a run that was killed, find what is left with
// .
/**
 * Don't reap [^7301ed2] crashed containers
 *
 * It mounts the Docker socket and can't start on a host with SELinux which keeps a
 * container from that socket. If this is left enabled on an SeLinux machine the
 * cluster is stopped in `afterAll`
 *
 * You're on the hook for cleaning up by running and actioning:
 *
 * ```sh
 * docker ps --filter label=axum-skeleton.k8s-e2e=true
 * ```
 *
 * [^7301ed2]:
 *     Yeah, as in Death Note
 */
process.env.TESTCONTAINERS_RYUK_DISABLED ??= "true";

/**
 * The k3s image to use.
 *
 * Minor version must match `pod-security.kubernetes.io/enforce-version` in `deploy/k8s/namespace.yaml`.
 */
export const K3S_IMAGE = "rancher/k3s:v1.35.8-k3s1";

/**
 * The node port that `startCluster` publishes on the host.
 *
 * A test that needs many connections to the API gives it a Service of type
 * `NodePort` on this port. `kubectl get --raw` goes through the API server,
 * one request at a time.
 */
export const API_NODE_PORT = 30080;

/**
 * Define a k3s container with a private `cgroup` namespace, as k3d does.
 *
 * The stock module shares the host `cgroup` namespace and bind-mounts
 * `/sys/fs/cgroup`. On cgroup v2 hosts with Docker's systemd cgroup driver,
 * this causes the kubelet to repeatedly recreate pod sandboxes.
 */
class PrivateCgroupK3sContainer extends K3sContainer {
  constructor(image: string) {
    super(image);
    // The HostConfig type of dockerode has no CgroupnsMode. The stock module
    // sets it the same way.
    (this.hostConfig as { CgroupnsMode?: string }).CgroupnsMode = "private";
    this.hostConfig.Binds = [];
    this.withLabels({ "axum-skeleton.k8s-e2e": "true" });
  }
}

/**
 * Start a cluster for one test run.
 *
 * The k3s network policy controller stays enabled to enforce NetworkPolicy.
 * The ingress controller and load balancer are disabled because tests do not use them.
 */
export async function startCluster(): Promise<StartedK3sContainer> {
  return new PrivateCgroupK3sContainer(K3S_IMAGE)
    .withCommand(["server", "--disable=traefik", "--disable=servicelb"])
    .withExposedPorts(API_NODE_PORT)
    .withStartupTimeout(180_000)
    .start();
}

export interface Result {
  exitCode: number;
  output: string;
}

/**
 * Run kubectl inside the k3s container.
 *
 * The host needs no kubectl, and its active context is not used.
 */
export async function kubectl(k3s: StartedK3sContainer, args: string[]): Promise<Result> {
  return k3s.exec([
    "kubectl",
    "--kubeconfig=/etc/rancher/k3s/k3s.yaml",
    "--request-timeout=30s",
    ...args,
  ]);
}

/** Run `kubectl` and throw with its output if the command fails. */
export async function kubectlOk(k3s: StartedK3sContainer, args: string[]): Promise<string> {
  const { exitCode, output } = await kubectl(k3s, args);
  if (exitCode !== 0) {
    throw new Error(`kubectl ${args.join(" ")} failed (${exitCode}):\n${output}`);
  }
  return output;
}

/** Run a host command and throw with its output if it fails. */
export async function run(command: string[], cwd: string): Promise<void> {
  const child = Bun.spawn(command, { cwd, stdout: "pipe", stderr: "pipe" });
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ]);
  if (exitCode !== 0) {
    throw new Error(`${command.join(" ")} failed (${exitCode}):\n${stdout}${stderr}`);
  }
}
