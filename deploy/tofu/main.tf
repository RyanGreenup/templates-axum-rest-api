# The `axum-skeleton` API on AWS: one Fargate task behind a public Application Load
# Balancer, with a certificate and a host name.
#
#   tofu init -backend-config=backend.hcl
#   tofu apply
#
# The VPC, its subnets and the hosted zone exist already and come in as
# variables. The two modules are copies, see modules/README.md.
#
# The load balancer terminates TLS. The server has no limit per client: put
# AWS WAF on the load balancer before this takes traffic you do not trust.

provider "aws" {
  region = var.region

  allowed_account_ids = [var.account_id]

  default_tags {
    tags = {
      ManagedBy = "opentofu"
      Stack     = "axum-skeleton"
    }
  }
}

locals {
  # The two ports the image listens on, see ENV in the Dockerfile.
  api_port   = 3000
  probe_port = 3001

  # The limits of the server that the settings below depend on, in seconds.
  # See the table in README.md.
  header_read_timeout = 75
  idle_timeout        = 60
  shutdown_delay      = 5
  shutdown_timeout    = 20

  # Seconds ECS waits between SIGTERM and SIGKILL.
  stop_timeout = 30
}

module "platform" {
  source = "./modules/fargate-platform"

  name            = var.name
  vpc_id          = var.vpc_id
  subnet_ids      = var.subnet_ids
  certificate_arn = aws_acm_certificate_validation.this.certificate_arn

  # The load balancer must close idle connections before
  # AXUM_SKELETON_HEADER_READ_TIMEOUT, or it can send requests on closed connections.
  # The module default of 300 seconds exceeds that timeout.
  # tests/plan.tftest.hcl checks the ordering.
  idle_timeout = local.idle_timeout

  tags = var.tags
}

module "api" {
  source = "./modules/ecs-fargate-service"

  name    = var.name
  cluster = module.platform.platform.cluster_arn
  vpc_id  = module.platform.platform.vpc_id
  subnets = module.platform.platform.subnet_ids

  listener_arn                    = module.platform.platform.https_listener_arn
  load_balancer_security_group_id = module.platform.platform.alb_security_group_id

  # Without a NAT gateway, the task needs a public address to pull images and
  # write logs. Its security group allows inbound traffic from the load balancer only.
  assign_public_ip = true

  # Users live in process memory, so tasks have separate state. Deployments
  # temporarily run two tasks. Move state out of the process before raising
  # this count and adding autoscaling.
  desired_count = 1

  # The smallest Fargate size. The server uses a few MiB.
  cpu    = 256
  memory = 512

  runtime_platform = { cpu_architecture = var.cpu_architecture }

  # A release registers each new image as a new task definition revision
  # and OpenTofu leaves it alone. The task definition here is the first one.
  release_owns_task_definition = true

  containers = {
    api = {
      image = var.image

      # See ENV in the Dockerfile. Only the API port gets a listener rule.
      # The probe port exposes /metrics and is not open to clients.
      portMappings = [
        { containerPort = local.api_port },
        { containerPort = local.probe_port },
      ]

      # ECS does not read HEALTHCHECK from the image, so repeat it here.
      # The image has no shell, so invoke the binary directly.
      healthCheck = {
        command     = ["CMD", "/usr/local/bin/axum-skeleton", "ready"]
        interval    = 10
        timeout     = 5
        retries     = 3
        startPeriod = 5
      }

      # The image holds one binary and the server writes no file.
      readonlyRootFilesystem = true

      # ECS removes the task from the target group before SIGTERM. Shutdown
      # takes up to the delay plus the timeout plus one second.
      # tests/plan.tftest.hcl checks that this timeout exceeds that sum.
      stopTimeout = local.stop_timeout

      # Not set: AXUM_SKELETON_HOST and the two ports, which the image sets, and
      # AXUM_SKELETON_MAX_CONNECTIONS. Fargate gives a task 65535 file descriptors,
      # so the default of 1000 connections fits, unlike on Kubernetes.
      environment = {
        AXUM_SKELETON_HEADER_READ_TIMEOUT = tostring(local.header_read_timeout)
        AXUM_SKELETON_SHUTDOWN_DELAY      = tostring(local.shutdown_delay)
        AXUM_SKELETON_SHUTDOWN_TIMEOUT    = tostring(local.shutdown_timeout)
      }
    }
  }

  load_balancers = {
    api = {
      container_port = local.api_port
      host_header    = [var.hostname]
      priority       = 100

      # Check the probe port to avoid replacing tasks at the API connection
      # limit. See "Probes and shutdown" in README.md.
      health_check = {
        path    = "/readyz"
        port    = local.probe_port
        matcher = "200"
      }
    }
  }

  force_delete = var.force_delete
  tags         = var.tags
}
