output "service_name" {
  description = "ECS service name."
  value       = var.name
}

output "task_definition_family" {
  description = "A release registers new revisions of this family."
  value       = aws_ecs_task_definition.this.family
}

output "repository_urls" {
  description = "ECR repository URLs for containers without an image."
  value       = { for k, r in aws_ecr_repository.this : k => r.repository_url }
}

output "task_role_arn" {
  description = "Role the containers run as."
  value       = aws_iam_role.task.arn
}

output "execution_role_arn" {
  description = "Role ECS starts the task with (image pulls, logs, secrets)."
  value       = aws_iam_role.execution.arn
}

output "task_security_group_id" {
  description = "Task security group ID. Allow it into resources the task must reach: allowed_security_groups = { tasks = module.site.task_security_group_id }."
  value       = aws_security_group.task.id
}

output "hostnames" {
  description = "Host names to point at the load balancer."
  value       = sort(flatten([for lb in values(var.load_balancers) : lb.host_header]))
}

output "secret_keys" {
  description = "Secret ARNs and their JSON keys. Each secret must contain its listed keys before a task can start."
  value = {
    for arn, keys in { for v in local.value_froms : join(":", slice(split(":", v), 0, 7)) => try(split(":", v)[7], "")... } :
    arn => sort(distinct(compact(keys)))
  }
}
