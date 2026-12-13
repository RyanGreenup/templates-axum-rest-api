// The CDK app of the `axum-skeleton` API. What differs between deployments comes in
// as context: on the command line with `-c key=value`, or under "context" in
// a `cdk.context.json` next to this package.
//
//   bun --bun run cdk deploy -c account=... -c region=... -c vpcId=... \
//     -c zoneName=example.com -c hostname=api.example.com

import { App, Tags } from "aws-cdk-lib";
import { AxumSkeletonStack } from "../lib/axum-skeleton-stack.ts";

const app = new App();

/** Read a required context value.
 *
 * Throw if the value is missing, empty, or not a string.
 */
function required(key: string): string {
  const value: unknown = app.node.tryGetContext(key);
  if (typeof value !== "string" || value === "") {
    throw new Error(`context value "${key}" is missing: pass -c ${key}=...`);
  }
  return value;
}

/** Read an optional context value.
 *
 * Return undefined if the value is missing, empty, or not a string.
 */
function optional(key: string): string | undefined {
  const value: unknown = app.node.tryGetContext(key);
  return typeof value === "string" && value !== "" ? value : undefined;
}

const cpuArchitecture = optional("cpuArchitecture");
if (cpuArchitecture !== undefined && cpuArchitecture !== "X86_64" && cpuArchitecture !== "ARM64") {
  throw new Error(`context value "cpuArchitecture" is X86_64 or ARM64, not ${cpuArchitecture}`);
}

const stack = new AxumSkeletonStack(app, "AxumSkeleton", {
  stackName: required("name"),
  // An explicit account and region: the lookups of the VPC and the zone need
  // them, and the stack then cannot land in another account by accident.
  env: { account: required("account"), region: required("region") },
  name: required("name"),
  vpcId: required("vpcId"),
  zoneName: required("zoneName"),
  hostname: required("hostname"),
  image: optional("image"),
  imageTag: optional("imageTag"),
  cpuArchitecture,
});

Tags.of(stack).add("ManagedBy", "cdk");
Tags.of(stack).add("Stack", "axum-skeleton");
