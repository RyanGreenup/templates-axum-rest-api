output "url" {
  description = "Where the API answers, once a task is healthy."
  value       = "https://${var.hostname}"
}

output "repository_url" {
  description = "ECR repository to push the image to. Null when `image` names one elsewhere."
  value       = try(module.api.repository_urls["api"], null)
}

output "cluster_name" {
  description = "ECS cluster of the service."
  value       = module.platform.cluster_name
}

output "service_name" {
  description = "ECS service of the API."
  value       = module.api.service_name
}

output "task_definition_family" {
  description = "A release registers new revisions of this family."
  value       = module.api.task_definition_family
}
