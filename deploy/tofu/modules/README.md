# Vendored modules

Copies of two modules from a local OpenTofu module collection
(`projects/tofu/modules`, commit `c79fefb`). That collection has no remote, and
this repository does not depend on anything outside itself, so they live here.

| Module | Makes |
|--------|-------|
| `fargate-platform` | One ECS cluster and one public Application Load Balancer, with an HTTPS listener that services add rules to. |
| `ecs-fargate-service` | One Fargate service: task definition, roles, log groups, security group, target group and listener rule. |

`variables.gen.tf` in each module is generated in the source collection. Do
not edit those two files here.

## Changes made here

`fargate-platform` is unchanged. `ecs-fargate-service` has three additions,
which a later copy from the source must keep:

- `containers.*.readonlyRootFilesystem` and `containers.*.stopTimeout` pass
  through to the container definition (`variables.tf`, `main.tf`).
- `load_balancers.*.health_check.port` points the target group health check at
  a port other than the one it sends to, and the task security group lets the
  load balancer in on it (`variables.tf`, `main.tf`, `service.tf`).
- Four runs at the end of `tests/contract.tftest.hcl` cover the above.

The server of this repository keeps its probes on a port of their own, see
"Probes and shutdown" in the root `README.md`. That is why the health check
port is needed.
