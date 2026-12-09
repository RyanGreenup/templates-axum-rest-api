# Test the input contract with a mocked AWS provider using `just test`.
# No emulator or credentials are needed.

mock_provider "aws" {
  mock_data "aws_vpc" {
    defaults = { cidr_block = "10.0.0.0/16" }
  }

  # Both subnets are found in the VPC.
  mock_data "aws_subnets" {
    defaults = { ids = ["subnet-0a", "subnet-0b"] }
  }

  mock_resource "aws_lb" {
    defaults = { arn = "arn:aws:elasticloadbalancing:ap-southeast-2:000000000000:loadbalancer/app/mw-prod/1" }
  }

  mock_resource "aws_lb_listener" {
    defaults = { arn = "arn:aws:elasticloadbalancing:ap-southeast-2:000000000000:listener/app/mw-prod/1/2" }
  }
}

# The mock skips the zone check. Its test assigns every subnet the same zone.
override_data {
  target = data.aws_subnet.zone
  values = { availability_zone = null }
}

variables {
  name            = "mw-prod"
  vpc_id          = "vpc-0abc"
  subnet_ids      = ["subnet-0a", "subnet-0b"]
  certificate_arn = "arn:aws:acm:ap-southeast-2:000000000000:certificate/7428087f-2b23-4393-82b8-8370b612e373"
}

run "defaults" {
  command = plan

  assert {
    condition = (
      aws_lb.this.idle_timeout == 300 &&
      aws_lb.this.client_keep_alive == 3600 &&
      aws_lb.this.desync_mitigation_mode == "defensive" &&
      aws_lb_listener.https.ssl_policy == "ELBSecurityPolicy-TLS13-1-2-2021-06" &&
      one([for s in aws_ecs_cluster.this.setting : s.value]) == "disabled"
    )
    error_message = "Defaults: idle 300 s, keep-alive 3600 s, defensive desync, TLS 1.2+ policy, no Container Insights."
  }
}

run "settings_follow_the_input" {
  command = plan

  variables {
    ssl_policy             = "ELBSecurityPolicy-TLS13-1-3-2021-06"
    idle_timeout           = 4000
    client_keep_alive      = 60
    desync_mitigation_mode = "strictest"
    container_insights     = "enhanced"
  }

  assert {
    condition = (
      aws_lb.this.idle_timeout == 4000 &&
      aws_lb.this.client_keep_alive == 60 &&
      aws_lb.this.desync_mitigation_mode == "strictest" &&
      aws_lb_listener.https.ssl_policy == "ELBSecurityPolicy-TLS13-1-3-2021-06" &&
      one([for s in aws_ecs_cluster.this.setting : s.value]) == "enhanced"
    )
    error_message = "Every setting reaches the resource it names."
  }
}

run "rejects_internal_prefix" {
  command = plan

  variables {
    name = "internal-prod"
  }

  expect_failures = [var.name]
}

run "rejects_sg_prefix" {
  command = plan

  variables {
    name = "sg-prod"
  }

  expect_failures = [var.name]
}

run "rejects_long_name" {
  command = plan

  variables {
    name = "a-platform-name-that-is-too-long-x"
  }

  expect_failures = [var.name]
}

run "rejects_one_subnet" {
  command = plan

  variables {
    subnet_ids = ["subnet-0a"]
  }

  expect_failures = [var.subnet_ids]
}

run "rejects_two_subnets_in_one_zone" {
  command = plan

  override_data {
    target = data.aws_subnet.zone
    values = { availability_zone = "ap-southeast-2a" }
  }

  expect_failures = [aws_lb.this]
}

run "rejects_subnet_of_another_vpc" {
  command = plan

  # Only one of the two is in the VPC.
  override_data {
    target = data.aws_subnets.in_vpc
    values = { ids = ["subnet-0a"] }
  }

  expect_failures = [aws_lb.this]
}

run "rejects_certificate_that_is_not_acm" {
  command = plan

  variables {
    certificate_arn = "arn:aws:iam::000000000000:server-certificate/example"
  }

  expect_failures = [var.certificate_arn]
}

run "rejects_default_certificate_twice" {
  command = plan

  variables {
    additional_certificate_arns = ["arn:aws:acm:ap-southeast-2:000000000000:certificate/7428087f-2b23-4393-82b8-8370b612e373"]
  }

  expect_failures = [var.additional_certificate_arns]
}

run "rejects_tls_1_0_policy" {
  command = plan

  variables {
    ssl_policy = "ELBSecurityPolicy-TLS13-1-0-2021-06"
  }

  expect_failures = [var.ssl_policy]
}

run "rejects_idle_timeout_over_4000" {
  command = plan

  variables {
    idle_timeout = 4001
  }

  expect_failures = [var.idle_timeout]
}

run "rejects_keep_alive_under_60" {
  command = plan

  variables {
    client_keep_alive = 59
  }

  expect_failures = [var.client_keep_alive]
}

run "rejects_unknown_desync_mode" {
  command = plan

  variables {
    desync_mitigation_mode = "off"
  }

  expect_failures = [var.desync_mitigation_mode]
}

run "rejects_container_insights_bool" {
  command = plan

  variables {
    container_insights = "true"
  }

  expect_failures = [var.container_insights]
}

run "rejects_aws_tag_key" {
  command = plan

  variables {
    tags = { "aws:owner" = "me" }
  }

  expect_failures = [var.tags]
}
