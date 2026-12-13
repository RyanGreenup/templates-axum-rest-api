/**
 * Applies `deploy/k8s` to a k3s cluster
 *
 *
 * This applies the manifests in a container and asserts that the
 * API deploys, becomes ready and answers, under the `restricted` Pod Security
 * Standard and the NetworkPolicy of the manifests.
 *
 * Needs Docker. The first run builds the image and pulls k3s.
 */
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type { StartedK3sContainer } from "@testcontainers/k3s";
import { parse } from "yaml";
import { API_NODE_PORT, K3S_IMAGE, kubectl, kubectlOk, run, startCluster } from "./cluster.ts";

const repo = fileURLToPath(new URL("../../../", import.meta.url));
const manifests = join(repo, "deploy/k8s");

const NAMESPACE = "axum-skeleton";
const IMAGE = "axum-skeleton:local";
const RECOMMENDED_LABELS = {
  "app.kubernetes.io/name": "axum-skeleton",
  "app.kubernetes.io/instance": "axum-skeleton",
  "app.kubernetes.io/component": "api",
  "app.kubernetes.io/part-of": "axum-skeleton",
  "app.kubernetes.io/managed-by": "kustomize",
};

interface Metadata {
  name: string;
  namespace?: string;
  labels?: Record<string, string>;
}
interface SecurityContext {
  [field: string]: unknown;
}
interface Pod {
  metadata: Metadata;
  spec: {
    automountServiceAccountToken?: boolean;
    serviceAccountName?: string;
    securityContext?: SecurityContext;
    containers: { name: string; securityContext?: SecurityContext }[];
    volumes?: unknown[];
  };
  status: {
    phase: string;
    podIP: string;
    conditions?: { type: string; status: string }[];
    containerStatuses?: {
      restartCount: number;
      lastState?: { terminated?: { reason: string } };
    }[];
  };
}

let k3s: StartedK3sContainer;
let applied = "";

const ns = (args: string[]) => ["-n", NAMESPACE, ...args];

async function json<T>(args: string[]): Promise<T> {
  return JSON.parse(await kubectlOk(k3s, [...args, "-o", "json"])) as T;
}

async function apiPod(): Promise<Pod> {
  const { items } = await json<{ items: Pod[] }>(
    ns(["get", "pods", "-l", "app.kubernetes.io/name=axum-skeleton"]),
  );
  expect(items).toHaveLength(1);
  return items[0]!;
}

/**
 * Run the workload in a pod in another namespace and return its output.
 *
 * The image has no other HTTP client. This command prints the response status
 * line or reports that no connection opened.
 */
async function askFromAnotherPod(name: string, host: string, port: number): Promise<string> {
  await kubectlOk(k3s, [
    "run",
    name,
    "--namespace=default",
    `--image=${IMAGE}`,
    "--image-pull-policy=Never",
    "--restart=Never",
    "--command",
    "--",
    "/usr/local/bin/axum-skeleton",
    "ready",
    `--host=${host}`,
    `--probe-port=${port}`,
  ]);
  // The command always ends: with an answer, or after its own timeouts.
  let phase = "";
  for (let attempt = 0; attempt < 60 && !["Succeeded", "Failed"].includes(phase); attempt++) {
    await Bun.sleep(1000);
    phase = await kubectlOk(k3s, [
      "get",
      "--namespace=default",
      `pod/${name}`,
      "-o",
      "jsonpath={.status.phase}",
    ]);
  }
  const logs = await kubectlOk(k3s, ["logs", "--namespace=default", name]);
  return `${phase}: ${logs}`;
}

/** Ask the probe listener of the API pod, through the API server. */
async function askProbes(path: string): Promise<string> {
  const pod = await apiPod();
  return kubectlOk(k3s, [
    "get",
    "--raw",
    `/api/v1/namespaces/${NAMESPACE}/pods/${pod.metadata.name}:3001/proxy/${path}`,
  ]);
}

/** The value of one gauge of `/metrics`. */
async function gauge(name: string): Promise<number> {
  const line = (await askProbes("metrics")).split("\n").find((l) => l.startsWith(`${name} `));
  return Number(line?.split(" ")[1]);
}

/** Ask `read` once a second until `done` accepts its answer, for at most `seconds`. */
async function eventually<T>(
  seconds: number,
  read: () => Promise<T>,
  done: (value: T) => boolean,
): Promise<T> {
  let value = await read();
  for (let attempt = 0; attempt < seconds && !done(value); attempt++) {
    await Bun.sleep(1000);
    value = await read();
  }
  return value;
}

/**
 * Send `total` requests, `clients` at a time, and count the answers by status.
 *
 * A request that gets no answer counts under the text of its error.
 */
async function flood(
  total: number,
  clients: number,
  send: (index: number) => Promise<Response>,
): Promise<Record<string, number>> {
  const counts: Record<string, number> = {};
  let next = 0;
  const client = async () => {
    while (next < total) {
      const index = next++;
      let answer: string;
      try {
        const response = await send(index);
        await response.arrayBuffer();
        answer = String(response.status);
      } catch (error) {
        answer = `no answer: ${String(error)}`;
      }
      counts[answer] = (counts[answer] ?? 0) + 1;
    }
  };
  await Promise.all(Array.from({ length: clients }, client));
  return counts;
}

async function diagnostics(): Promise<string> {
  const parts = await Promise.all(
    [
      ["get", "all", "-o", "wide"],
      ["describe", "pods"],
      ["logs", "deployment/axum-skeleton", "--tail=50"],
      ["get", "events", "--sort-by=.lastTimestamp"],
    ].map(async (args) => (await kubectl(k3s, ns(args))).output),
  );
  return parts.join("\n");
}

beforeAll(async () => {
  // The image of the Dockerfile, as `just docker-build` makes it.
  await run(["docker", "build", "-f", "Dockerfile", "--target", "runtime", "-t", IMAGE, "."], repo);

  const scratch = await mkdtemp(join(tmpdir(), "axum-skeleton-k8s-"));
  try {
    const archive = join(scratch, "image.tar");
    await run(["docker", "save", IMAGE, "-o", archive], repo);
    k3s = await startCluster();
    // The cluster has no registry to pull from: load the image into the
    // image store of its container runtime.
    await k3s.copyFilesToContainer([{ source: archive, target: "/tmp/image.tar" }]);
    const imported = await k3s.exec(["ctr", "images", "import", "/tmp/image.tar"]);
    expect(imported.exitCode, imported.output).toBe(0);
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }

  await k3s.copyDirectoriesToContainer([{ source: manifests, target: "/tmp/k8s" }]);
  applied = await kubectlOk(k3s, ["apply", "-k", "/tmp/k8s"]);

  const rollout = await kubectl(
    k3s,
    ns(["rollout", "status", "deployment/axum-skeleton", "--timeout=180s"]),
  );
  if (rollout.exitCode !== 0) {
    throw new Error(`${rollout.output}\n${await diagnostics()}`);
  }
}, 900_000);

afterAll(async () => {
  await k3s?.stop();
});

describe("the manifests in deploy/k8s", () => {
  test("apply with no warning from the API server", () => {
    // `warn: restricted` in the namespace makes the API server answer with a
    // warning for a pod template that the newest standard would reject.
    expect(applied).not.toContain("Warning");
    for (const kind of [
      "namespace",
      "serviceaccount",
      "service",
      "deployment.apps",
      "networkpolicy.networking.k8s.io",
    ]) {
      expect(applied).toContain(`${kind}/axum-skeleton created`);
    }
  });

  test("run on the Kubernetes minor version that the namespace pins", async () => {
    const version = await json<{ serverVersion: { major: string; minor: string } }>(["version"]);
    const namespace = await json<{ metadata: Metadata }>(["get", "namespace", NAMESPACE]);
    const pinned = namespace.metadata.labels?.["pod-security.kubernetes.io/enforce-version"];
    expect(pinned).toBe(`v${version.serverVersion.major}.${version.serverVersion.minor}`);
    expect(K3S_IMAGE).toContain(`:${pinned}.`);
  });

  test("put the namespace under the restricted Pod Security Standard", async () => {
    const namespace = await json<{ metadata: Metadata }>(["get", "namespace", NAMESPACE]);
    expect(namespace.metadata.labels).toMatchObject({
      "pod-security.kubernetes.io/enforce": "restricted",
      "pod-security.kubernetes.io/audit": "restricted",
      "pod-security.kubernetes.io/audit-version": "latest",
      "pod-security.kubernetes.io/warn": "restricted",
      "pod-security.kubernetes.io/warn-version": "latest",
    });
  });

  test("give every object the recommended labels and the version of the workspace", async () => {
    const cargo = await readFile(join(repo, "Cargo.toml"), "utf8");
    const version = /^\[workspace\.package\]\nversion = "(.+)"$/m.exec(cargo)?.[1];
    expect(version).toBeDefined();
    const expected = { ...RECOMMENDED_LABELS, "app.kubernetes.io/version": version! };

    const namespace = await json<{ metadata: Metadata }>(["get", "namespace", NAMESPACE]);
    const { items } = await json<{ items: { kind: string; metadata: Metadata }[] }>(
      ns([
        "get",
        "serviceaccount/axum-skeleton",
        "service/axum-skeleton",
        "deployment/axum-skeleton",
        "networkpolicy/axum-skeleton",
      ]),
    );
    expect(items).toHaveLength(4);
    for (const object of [namespace, ...items, await apiPod()]) {
      expect(object.metadata.labels, object.metadata.name).toMatchObject(expected);
    }
  });

  test("deploy one pod that is ready and did not restart", async () => {
    const pod = await apiPod();
    expect(pod.status.phase).toBe("Running");
    const ready = pod.status.conditions?.find(({ type }) => type === "Ready");
    expect(ready?.status).toBe("True");
    expect(pod.status.containerStatuses?.map(({ restartCount }) => restartCount)).toEqual([0]);
  });

  test("run the pod as a restricted pod with a read-only root file system", async () => {
    const pod = await apiPod();
    expect(pod.spec.serviceAccountName).toBe("axum-skeleton");
    expect(pod.spec.automountServiceAccountToken).toBe(false);
    // No service account token, and no other volume.
    expect(pod.spec.volumes ?? []).toEqual([]);
    expect(pod.spec.securityContext).toMatchObject({
      runAsNonRoot: true,
      runAsUser: 10001,
      seccompProfile: { type: "RuntimeDefault" },
    });
    expect(pod.spec.containers).toHaveLength(1);
    expect(pod.spec.containers[0]!.securityContext).toMatchObject({
      privileged: false,
      allowPrivilegeEscalation: false,
      readOnlyRootFilesystem: true,
      capabilities: { drop: ["ALL"] },
    });
  });

  test("answer the readiness probe with a 200", async () => {
    const pod = await apiPod();
    // Through the API server, which reaches the pod from the node like the
    // kubelet does.
    const ready = await kubectlOk(k3s, [
      "get",
      "--raw",
      `/api/v1/namespaces/${NAMESPACE}/pods/${pod.metadata.name}:3001/proxy/readyz`,
    ]);
    expect(JSON.parse(ready)).toEqual({ status: "ready" });

    // And from inside the container, as the health check of the image.
    const check = await kubectl(
      k3s,
      ns(["exec", pod.metadata.name, "--", "/usr/local/bin/axum-skeleton", "ready"]),
    );
    expect(check.exitCode, check.output).toBe(0);
  });

  test("start with the default connection limit under the descriptor limit of the node", async () => {
    // A pod cannot set its limit on open files. The server gets the soft
    // limit of the container runtime and raises it as far as it needs.
    const pod = await apiPod();
    const metrics = await kubectlOk(k3s, [
      "get",
      "--raw",
      `/api/v1/namespaces/${NAMESPACE}/pods/${pod.metadata.name}:3001/proxy/metrics`,
    ]);
    expect(metrics).toContain("http_server_connections_limit 1000");
  });

  test("serve the API through the Service", async () => {
    const endpoints = await json<{
      items: { endpoints?: { conditions?: { ready?: boolean } }[] }[];
    }>(ns(["get", "endpointslices", "-l", "kubernetes.io/service-name=axum-skeleton"]));
    const ready = endpoints.items.flatMap((slice) => slice.endpoints ?? []);
    expect(ready.map((endpoint) => endpoint.conditions?.ready)).toEqual([true]);

    const users = await kubectlOk(k3s, [
      "get",
      "--raw",
      `/api/v1/namespaces/${NAMESPACE}/services/http:axum-skeleton:http/proxy/v1/users`,
    ]);
    expect(JSON.parse(users)).toEqual({ users: [], next: null });
  });
});

describe("the namespace", () => {
  test("rejects a pod that is not restricted", async () => {
    const pod = parse(
      await kubectlOk(k3s, ns(["get", "pod", (await apiPod()).metadata.name, "-o", "yaml"])),
    ) as Pod;
    const privileged = {
      apiVersion: "v1",
      kind: "Pod",
      metadata: { name: "not-restricted", namespace: NAMESPACE },
      spec: {
        ...pod.spec,
        containers: pod.spec.containers.map((container) => ({
          ...container,
          securityContext: {
            ...container.securityContext,
            privileged: true,
            allowPrivilegeEscalation: true,
          },
        })),
      },
    };
    await k3s.copyContentToContainer([
      { content: JSON.stringify(privileged), target: "/tmp/not-restricted.json" },
    ]);
    const result = await kubectl(k3s, [
      "create",
      "--dry-run=server",
      "-f",
      "/tmp/not-restricted.json",
    ]);
    expect(result.exitCode).not.toBe(0);
    expect(result.output).toContain('violates PodSecurity "restricted:v1.35"');
  });
});

describe("the network policy", () => {
  test("lets another pod reach the API and keeps it from the probe port", async () => {
    const service = await json<{ spec: { clusterIP: string } }>(ns(["get", "service", "axum-skeleton"]));
    const pod = await apiPod();

    // The API has no /readyz, so a 404 is an answer from the API.
    const api = await askFromAnotherPod("ask-api", service.spec.clusterIP, 80);
    expect(api).toContain("is not ready: HTTP/1.1 404 Not Found");

    // The network plugin starts to enforce a policy some seconds after the
    // pod is ready, and until then the port is open. Ask until it is closed.
    // A policy that never closes it fails here after a minute.
    const refused = `failed to ask the probe listener on ${pod.status.podIP}:3001`;
    const deadline = Date.now() + 60_000;
    let probes = "";
    for (let attempt = 0; !probes.includes(refused) && Date.now() < deadline; attempt++) {
      probes = await askFromAnotherPod(`ask-probes-${attempt}`, pod.status.podIP, 3001);
    }
    expect(probes).toContain(refused);
  }, 180_000);
});

// This block fills the user registry, so it is the last one.
describe("the deployment under abuse", () => {
  // The limits of the server. `Users::DEFAULT_LIMIT`, `MAX_BODY_BYTES`,
  // `PageSize::MAX`, `UserName::MAX_CHARS`, `MAX_BUFFER_BYTES` and
  // `Limits::default().max_connections` in the crates have the same values.
  const REGISTRY_LIMIT = 10_000;
  const MAX_BODY_BYTES = 4 * 1024;
  const PAGE_SIZE = 50;
  const MAX_CONNECTIONS = 1000;
  const MAX_BUFFER_BYTES = 16 * 1024;
  // The name that takes the most memory: the most characters, of four bytes each.
  const LARGEST_NAME = "\u{1F600}".repeat(64);
  // Under `Limits::default().max_requests`, so the server sheds no request.
  const CLIENTS = 200;

  test("stays up, keeps its limits and answers every request", async () => {
    // The state of the pod says why a step failed, for example `OOMKilled`.
    await abuse().catch(async (error: unknown) => {
      console.error(await diagnostics());
      throw error;
    });
  }, 600_000);

  async function abuse(): Promise<void> {
    const service = {
      apiVersion: "v1",
      kind: "Service",
      metadata: { name: "abuse", namespace: NAMESPACE },
      spec: {
        type: "NodePort",
        selector: { "app.kubernetes.io/name": "axum-skeleton" },
        ports: [{ port: 80, targetPort: "http", nodePort: API_NODE_PORT }],
      },
    };
    await k3s.copyContentToContainer([
      { content: JSON.stringify(service), target: "/tmp/abuse-service.json" },
    ]);
    await kubectlOk(k3s, ["apply", "-f", "/tmp/abuse-service.json"]);

    const host = k3s.getHost();
    const port = k3s.getMappedPort(API_NODE_PORT);
    const users = `http://${host}:${port}/v1/users`;
    const post = (body: string) =>
      fetch(users, { method: "POST", headers: { "content-type": "application/json" }, body });
    // Every user is as large as a user can be, so that the registry and
    // each page of the list take the memory that the budget allows them.
    const create = () => post(JSON.stringify({ name: LARGEST_NAME }));
    const reachable = await eventually(
      30,
      () => fetch(users).then((response) => response.status, () => 0),
      (status) => status === 200,
    );
    expect(reachable).toBe(200);

    // 1. More users than the registry holds. It takes exactly its limit.
    const spare = 2_000;
    expect(await flood(REGISTRY_LIMIT + spare, CLIENTS, create)).toEqual({
      "201": REGISTRY_LIMIT,
      "507": spare,
    });

    // 2. More connections than the server opens, and none of them lets go.
    // Each holds as much memory of the server as one connection can.
    //
    // Half never finish their headers, and send almost as many bytes of them
    // as the server buffers. One more KiB and the server answers `431`.
    //
    // Half ask for full pages of the list and never read them. One page fits
    // in the buffers of the network between the server and this test, and
    // the server would then hold nothing. So each connection asks for many
    // pages at once: the buffers on the way fill, and the server keeps the
    // rest.
    const head = "GET /v1/users HTTP/1.1\r\nHost: abuse\r\n";
    const unfinished = `${head}X-Pad: ${"x".repeat(MAX_BUFFER_BYTES - 1024)}`;
    const unread = `${head}\r\n`.repeat(256);
    const held = Array.from({ length: MAX_CONNECTIONS + 500 }, (_, index) => {
      const socket = connect(port, host);
      socket.on("error", () => {});
      socket.pause();
      socket.write(index % 2 === 0 ? unfinished : unread);
      return socket;
    });
    try {
      const open = () => gauge("http_server_connections_open");
      expect(await eventually(30, open, (count) => count >= MAX_CONNECTIONS)).toBe(MAX_CONNECTIONS);
      // Long enough for the kubelet to probe a full server more than once.
      await Bun.sleep(15_000);
      expect(await open()).toBe(MAX_CONNECTIONS);
      expect(JSON.parse(await askProbes("readyz"))).toEqual({ status: "ready" });
    } finally {
      for (const socket of held) socket.destroy();
    }
    // The places come back. `fetch` keeps some connections open for reuse.
    const left = await eventually(
      30,
      () => gauge("http_server_connections_open"),
      (count) => count <= CLIENTS,
    );
    expect(left).toBeLessThanOrEqual(CLIENTS);

    // 3. Every kind of request at once, on the full registry. A body of
    // exactly the size limit is the largest that the server reads.
    const largest = JSON.stringify({ name: "x".repeat(MAX_BODY_BYTES - '{"name":""}'.length) });
    const kinds: [status: string, send: () => Promise<Response>][] = [
      ["200", () => fetch(users)],
      ["400", () => post("{")],
      ["404", () => fetch(`${users}/0198c0de-0000-7000-8000-000000000000`)],
      ["405", () => fetch(users, { method: "DELETE" })],
      ["422", () => post(largest)],
      ["507", create],
    ];
    const each = 500;
    const answers = await flood(each * kinds.length, CLIENTS, (index) =>
      kinds[index % kinds.length]![1](),
    );

    // The same process answered all of it, and it is still in service. This
    // comes before the answers: a restart explains every answer that is missing.
    const pod = await apiPod();
    expect(pod.status.containerStatuses?.[0]?.lastState?.terminated).toBeUndefined();
    expect(pod.status.containerStatuses?.map((status) => status.restartCount)).toEqual([0]);
    expect(answers).toEqual(Object.fromEntries(kinds.map(([status]) => [status, each])));
    expect(pod.status.conditions).toContainEqual(
      expect.objectContaining({ type: "Ready", status: "True" }),
    );
    // Every user is still there, and the pages give each one once.
    const ids = new Set<string>();
    let pages = 0;
    for (let after: string | null = null, last = false; !last; pages++) {
      const page = (await (
        await fetch(after === null ? users : `${users}?after=${after}`)
      ).json()) as { users: { id: string }[]; next: string | null };
      expect(page.users.length).toBeLessThanOrEqual(PAGE_SIZE);
      for (const user of page.users) ids.add(user.id);
      after = page.next;
      last = after === null;
    }
    expect(ids.size).toBe(REGISTRY_LIMIT);
    expect(pages).toBe(REGISTRY_LIMIT / PAGE_SIZE);
  }
});
