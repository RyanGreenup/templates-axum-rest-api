# One Fargate service runs a site's containers, e.g. a CMS and frontend
# communicating over localhost or an API server. A shared load balancer routes
# by host name.
#
# Containers reference database, bucket and secret outputs supplied by the caller.
#
# The platform or caller owns the VPC, load balancer, certificates and DNS.
# CI deploy roles and WAF are also outside this module.

data "aws_region" "current" {}

data "aws_caller_identity" "current" {}

locals {
  # Containers without an image get an ECR repository of their own.
  repositories = toset([for k, c in var.containers : k if c.image == null])

  image = {
    for k, c in var.containers : k => coalesce(c.image, try("${aws_ecr_repository.this[k].repository_url}:bootstrap", null))
  }

  # The port each load balancer entry sends to.
  container_port = {
    for k, lb in var.load_balancers : k => coalesce(lb.container_port, try(var.containers[k].portMappings[0].containerPort, null), 0)
  }

  # Allow load balancer health checks on ports separate from traffic ports.
  health_check_port = {
    for k, lb in var.load_balancers : k => lb.health_check.port
    if lb.health_check.port != null && lb.health_check.port != local.container_port[k]
  }

  # Extract secret ARNs (the first seven fields of ARN:KEY::) for the
  # execution role and secret_keys output.
  value_froms  = distinct(flatten([for c in values(var.containers) : values(c.secrets)]))
  reads_secret = anytrue([for c in values(var.containers) : length(c.secrets) > 0])
  secret_arns  = distinct([for v in local.value_froms : join(":", slice(split(":", v), 0, 7))])
}

resource "aws_ecr_repository" "this" {
  for_each = local.repositories

  name                 = "${var.name}/${each.key}"
  image_tag_mutability = "IMMUTABLE"
  force_delete         = var.force_delete

  image_scanning_configuration {
    scan_on_push = true
  }

  encryption_configuration {
    encryption_type = "AES256"
  }

  tags = var.tags
}

resource "aws_ecr_lifecycle_policy" "this" {
  for_each = aws_ecr_repository.this

  repository = each.value.name
  policy = jsonencode({
    rules = [
      {
        rulePriority = 1
        description  = "Delete untagged images after a week"
        selection = {
          tagStatus   = "untagged"
          countType   = "sinceImagePushed"
          countUnit   = "days"
          countNumber = 7
        }
        action = { type = "expire" }
      },
      {
        rulePriority = 2
        description  = "Keep the 20 newest images, enough to roll back"
        selection = {
          tagStatus   = "any"
          countType   = "imageCountMoreThan"
          countNumber = 20
        }
        action = { type = "expire" }
      },
    ]
  })
}

resource "aws_cloudwatch_log_group" "container" {
  for_each = var.containers

  name              = "/ecs/${var.name}/${each.key}"
  retention_in_days = var.log_retention_days
  tags              = var.tags
}

resource "aws_ecs_task_definition" "this" {
  family                   = var.name
  requires_compatibilities = ["FARGATE"]
  network_mode             = "awsvpc"
  cpu                      = var.cpu
  memory                   = var.memory
  execution_role_arn       = aws_iam_role.execution.arn
  task_role_arn            = aws_iam_role.task.arn

  runtime_platform {
    operating_system_family = "LINUX"
    cpu_architecture        = var.runtime_platform.cpu_architecture
  }

  # Sort ECS environment and secret lists to prevent definition churn.
  container_definitions = jsonencode([
    for k in sort(keys(var.containers)) : merge(
      {
        name         = k
        image        = local.image[k]
        essential    = var.containers[k].essential
        portMappings = var.containers[k].portMappings
        dependsOn    = var.containers[k].dependsOn
        environment  = [for n in sort(keys(var.containers[k].environment)) : { name = n, value = var.containers[k].environment[n] }]
        secrets      = [for n in sort(keys(var.containers[k].secrets)) : { name = n, valueFrom = var.containers[k].secrets[n] }]
        logConfiguration = {
          logDriver = "awslogs"
          options = {
            "awslogs-group"         = aws_cloudwatch_log_group.container[k].name
            "awslogs-region"        = data.aws_region.current.region
            "awslogs-stream-prefix" = k
          }
        }
      },
      var.containers[k].cpu == null ? {} : { cpu = var.containers[k].cpu },
      var.containers[k].memory == null ? {} : { memory = var.containers[k].memory },
      var.containers[k].command == null ? {} : { command = var.containers[k].command },
      var.containers[k].healthCheck == null ? {} : { healthCheck = var.containers[k].healthCheck },
      var.containers[k].readonlyRootFilesystem == null ? {} : { readonlyRootFilesystem = var.containers[k].readonlyRootFilesystem },
      var.containers[k].stopTimeout == null ? {} : { stopTimeout = var.containers[k].stopTimeout },
    )
  ])

  tags = var.tags

  lifecycle {
    precondition {
      condition = alltrue(flatten([
        for c in values(var.containers) : [for d in c.dependsOn : contains(keys(var.containers), d.containerName)]
      ]))
      error_message = "dependsOn names a container that is not in containers."
    }

    precondition {
      condition = alltrue(flatten([
        for c in values(var.containers) : [
          for d in c.dependsOn : d.condition != "HEALTHY" || try(var.containers[d.containerName].healthCheck != null, true)
        ]
      ]))
      error_message = "A HEALTHY dependency needs a healthCheck on the container it waits for."
    }

    # COMPLETE and SUCCESS require a nonessential container: an essential
    # container's exit stops the task.
    precondition {
      condition = alltrue(flatten([
        for c in values(var.containers) : [
          for d in c.dependsOn : !contains(["COMPLETE", "SUCCESS"], d.condition) || !try(var.containers[d.containerName].essential, false)
        ]
      ]))
      error_message = "A COMPLETE or SUCCESS dependency waits for a container that exits; set essential = false on it."
    }
  }
}
