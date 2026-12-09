# Test the input contract with a mocked AWS provider, without an emulator or
# credentials. Run with `just test`.

mock_provider "aws" {
  mock_data "aws_region" {
    defaults = { region = "ap-southeast-2" }
  }

  mock_data "aws_caller_identity" {
    defaults = { account_id = "000000000000" }
  }

  mock_data "aws_iam_policy_document" {
    defaults = { json = "{\"Version\":\"2012-10-17\",\"Statement\":[]}" }
  }

  mock_resource "aws_iam_role" {
    defaults = { arn = "arn:aws:iam::000000000000:role/mock" }
  }

  mock_resource "aws_lb_target_group" {
    defaults = { arn = "arn:aws:elasticloadbalancing:ap-southeast-2:000000000000:targetgroup/mock/1" }
  }

  mock_resource "aws_ecs_task_definition" {
    defaults = { arn = "arn:aws:ecs:ap-southeast-2:000000000000:task-definition/mock:1" }
  }

  mock_resource "aws_ecr_repository" {
    defaults = {
      arn            = "arn:aws:ecr:ap-southeast-2:000000000000:repository/mock"
      repository_url = "000000000000.dkr.ecr.ap-southeast-2.amazonaws.com/mock"
    }
  }
}

# A CMS and frontend deployment with other module outputs as plain strings.
variables {
  name                            = "site-prod"
  cluster                         = "arn:aws:ecs:ap-southeast-2:000000000000:cluster/mw-prod"
  vpc_id                          = "vpc-1"
  subnets                         = ["subnet-1", "subnet-2"]
  listener_arn                    = "arn:aws:elasticloadbalancing:ap-southeast-2:000000000000:listener/app/mw-prod/1/2"
  load_balancer_security_group_id = "sg-alb"
  task_role_policies              = { media = "{\"Version\":\"2012-10-17\",\"Statement\":[]}" }
  containers = {
    cms = {
      portMappings = [{ containerPort = 1337 }]
      healthCheck  = { command = ["CMD", "true"] }
      environment  = { WEB_URL = "https://example.test", DATABASE_HOST = "db.internal" }
      secrets = {
        DATABASE_PASSWORD = "arn:aws:secretsmanager:ap-southeast-2:000000000000:secret:rds!db-a2faf028-7ac6-fe82-aa74-b42ce034d53f-WWuIVk:password::"
        APP_KEYS          = "arn:aws:secretsmanager:ap-southeast-2:000000000000:secret:site-prod/app-AbCdEf:APP_KEYS::"
      }
    }
    web = {
      portMappings = [{ containerPort = 3000 }]
      dependsOn    = [{ containerName = "cms", condition = "HEALTHY" }]
      secrets = {
        PREVIEW = "arn:aws:secretsmanager:ap-southeast-2:000000000000:secret:site-prod/app-AbCdEf:PREVIEW_SECRET::"
        KEYS    = "arn:aws:secretsmanager:ap-southeast-2:000000000000:secret:site-prod/app-AbCdEf:APP_KEYS::"
      }
    }
    worker = {}
  }
  load_balancers = {
    cms = { host_header = ["cms.example.test"], priority = 100, health_check = { path = "/_health" } }
    web = { host_header = ["example.test", "www.example.test"], priority = 101 }
  }
}

run "wires_a_two_container_site" {
  command = plan

  assert {
    condition     = length(aws_lb_target_group.this) == 2 && !contains(keys(aws_lb_target_group.this), "worker")
    error_message = "Only load_balancers entries are routed."
  }

  assert {
    condition = (
      aws_lb_listener_rule.this["cms"].priority == 100 && aws_lb_listener_rule.this["web"].priority == 101 &&
      aws_lb_target_group.this["cms"].port == 1337 && one(aws_lb_target_group.this["cms"].health_check).path == "/_health"
    )
    error_message = "Each rule has its priority, and the target group the container's first port and its health check."
  }

  assert {
    condition     = length(aws_ecr_repository.this) == 3
    error_message = "Each image-less container needs its own repository."
  }

  assert {
    condition     = output.hostnames == tolist(["cms.example.test", "example.test", "www.example.test"])
    error_message = "hostnames lists every host_header, sorted."
  }

  assert {
    condition     = length(aws_iam_role_policy.task) == 1 && aws_iam_role_policy.task["media"].name == "media"
    error_message = "Each task_role_policies entry is one inline policy."
  }

  assert {
    condition     = length(aws_ecs_service.this) == 1 && length(aws_ecs_service.managed) == 0
    error_message = "By default a release owns the task definition."
  }
}

run "container_definitions_are_ecs_shaped" {
  command = plan

  assert {
    condition = (
      jsondecode(aws_ecs_task_definition.this.container_definitions)[0].name == "cms" &&
      jsondecode(aws_ecs_task_definition.this.container_definitions)[0].environment == [
        { name = "DATABASE_HOST", value = "db.internal" },
        { name = "WEB_URL", value = "https://example.test" },
      ] &&
      jsondecode(aws_ecs_task_definition.this.container_definitions)[0].healthCheck.startPeriod == 60 &&
      jsondecode(aws_ecs_task_definition.this.container_definitions)[0].portMappings[0].protocol == "tcp" &&
      jsondecode(aws_ecs_task_definition.this.container_definitions)[1].dependsOn[0].condition == "HEALTHY"
    )
    error_message = "Containers encode as ECS container definitions: sorted environment lists, healthCheck defaults, tcp ports, dependsOn as given."
  }
}

run "secrets_grant_and_group_by_arn" {
  command = plan

  assert {
    condition = toset(local.secret_arns) == toset([
      "arn:aws:secretsmanager:ap-southeast-2:000000000000:secret:rds!db-a2faf028-7ac6-fe82-aa74-b42ce034d53f-WWuIVk",
      "arn:aws:secretsmanager:ap-southeast-2:000000000000:secret:site-prod/app-AbCdEf",
    ]) && length(aws_iam_role_policy.execution_secrets) == 1
    error_message = "The execution role may read each distinct secret ARN once."
  }

  assert {
    condition     = output.secret_keys["arn:aws:secretsmanager:ap-southeast-2:000000000000:secret:site-prod/app-AbCdEf"] == tolist(["APP_KEYS", "PREVIEW_SECRET"])
    error_message = "secret_keys lists each key of a secret once, sorted."
  }
}

run "no_secrets_no_routing" {
  command = plan

  variables {
    containers = {
      app = { image = "public.ecr.aws/nginx/nginx:1", portMappings = [{ containerPort = 80 }] }
    }
    load_balancers     = {}
    task_role_policies = {}
  }

  assert {
    condition = (
      length(aws_iam_role_policy.execution_secrets) == 0 && length(aws_lb_target_group.this) == 0 &&
      length(aws_ecr_repository.this) == 0 && length(aws_iam_role_policy.task) == 0
    )
    error_message = "A plain container with an image gets no secret access, routing or repository."
  }
}

run "rejects_healthy_dependency_without_check" {
  command = plan

  variables {
    containers = {
      cms = { portMappings = [{ containerPort = 1337 }] }
      web = { portMappings = [{ containerPort = 3000 }], dependsOn = [{ containerName = "cms", condition = "HEALTHY" }] }
    }
  }

  expect_failures = [aws_ecs_task_definition.this]
}

run "rejects_dependency_on_unknown_container" {
  command = plan

  variables {
    containers = {
      cms = { portMappings = [{ containerPort = 1337 }] }
      web = { portMappings = [{ containerPort = 3000 }], dependsOn = [{ containerName = "api", condition = "START" }] }
    }
  }

  expect_failures = [aws_ecs_task_definition.this]
}

run "rejects_unknown_dependency_condition" {
  command = plan

  variables {
    containers = {
      cms = { portMappings = [{ containerPort = 1337 }] }
      web = { portMappings = [{ containerPort = 3000 }], dependsOn = [{ containerName = "cms", condition = "READY" }] }
    }
  }

  expect_failures = [var.containers]
}

run "rejects_shared_port" {
  command = plan

  variables {
    containers = {
      cms = { portMappings = [{ containerPort = 3000 }] }
      web = { portMappings = [{ containerPort = 3000 }] }
    }
  }

  expect_failures = [var.containers]
}

run "rejects_secret_that_is_not_an_arn" {
  command = plan

  variables {
    containers = {
      cms = { portMappings = [{ containerPort = 1337 }], secrets = { APP_KEYS = "APP_KEYS" } }
      web = { portMappings = [{ containerPort = 3000 }] }
    }
  }

  expect_failures = [var.containers]
}

run "rejects_start_period_too_long" {
  command = plan

  variables {
    containers = {
      cms = { portMappings = [{ containerPort = 1337 }], healthCheck = { command = ["CMD", "true"], startPeriod = 600 } }
      web = { portMappings = [{ containerPort = 3000 }] }
    }
  }

  expect_failures = [var.containers]
}

run "rejects_duplicate_priority" {
  command = plan

  variables {
    load_balancers = {
      cms = { host_header = ["cms.example.test"], priority = 100 }
      web = { host_header = ["example.test"], priority = 100 }
    }
  }

  expect_failures = [var.load_balancers]
}

run "rejects_load_balancer_for_unknown_container" {
  command = plan

  variables {
    load_balancers = {
      api = { host_header = ["api.example.test"], priority = 100 }
    }
  }

  expect_failures = [var.load_balancers]
}

run "rejects_load_balancer_without_port" {
  command = plan

  variables {
    load_balancers = {
      worker = { host_header = ["worker.example.test"], priority = 100 }
    }
  }

  expect_failures = [aws_lb_target_group.this]
}

run "rejects_bad_host_header" {
  command = plan

  variables {
    load_balancers = {
      cms = { host_header = ["https://cms.example.test"], priority = 100 }
    }
  }

  expect_failures = [var.load_balancers]
}

run "rejects_memory_fargate_refuses" {
  command = plan

  variables {
    cpu    = 256
    memory = 4096
  }

  expect_failures = [var.memory]
}

run "rejects_unknown_architecture" {
  command = plan

  variables {
    runtime_platform = { cpu_architecture = "ARM" }
  }

  expect_failures = [var.runtime_platform]
}

run "rejects_long_name" {
  command = plan

  variables {
    name = "a-site-name-that-is-too-long"
  }

  expect_failures = [var.name]
}

run "probes_on_a_port_of_their_own" {
  command = plan

  variables {
    containers = {
      api = {
        portMappings           = [{ containerPort = 3000 }, { containerPort = 3001 }]
        readonlyRootFilesystem = true
        stopTimeout            = 45
      }
    }
    load_balancers = {
      api = { host_header = ["api.example.test"], priority = 100, health_check = { path = "/readyz", port = 3001 } }
    }
  }

  assert {
    condition = (
      jsondecode(aws_ecs_task_definition.this.container_definitions)[0].readonlyRootFilesystem == true &&
      jsondecode(aws_ecs_task_definition.this.container_definitions)[0].stopTimeout == 45
    )
    error_message = "readonlyRootFilesystem and stopTimeout reach the container definition."
  }

  assert {
    condition = (
      aws_lb_target_group.this["api"].port == 3000 &&
      aws_lb_target_group.this["api"].health_check[0].port == "3001" &&
      aws_vpc_security_group_ingress_rule.task_from_alb["api"].from_port == 3000 &&
      aws_vpc_security_group_ingress_rule.task_health_from_alb["api"].from_port == 3001
    )
    error_message = "The target group sends to container_port and health-checks health_check.port, and the load balancer is let in on both."
  }
}

run "health_check_on_the_traffic_port_by_default" {
  command = plan

  assert {
    condition = (
      aws_lb_target_group.this["cms"].health_check[0].port == "traffic-port" &&
      length(aws_vpc_security_group_ingress_rule.task_health_from_alb) == 0 &&
      !can(jsondecode(aws_ecs_task_definition.this.container_definitions)[0].stopTimeout)
    )
    error_message = "Without health_check.port the check stays on the traffic port, and unset container fields are left out."
  }
}

run "rejects_health_check_on_unmapped_port" {
  command = plan

  variables {
    load_balancers = {
      cms = { host_header = ["cms.example.test"], priority = 100, health_check = { port = 9000 } }
    }
  }

  expect_failures = [aws_lb_target_group.this]
}

run "rejects_stop_timeout_fargate_refuses" {
  command = plan

  variables {
    containers = { app = { stopTimeout = 300 } }
  }

  expect_failures = [var.containers]
}
