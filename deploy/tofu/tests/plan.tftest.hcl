# Plans the whole stack against a mocked AWS provider: no credentials, and
# nothing is made. Run with `just tofu-check`.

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

  mock_data "aws_vpc" {
    defaults = { cidr_block = "10.0.0.0/16" }
  }

  # Both subnets are found in the VPC.
  mock_data "aws_subnets" {
    defaults = { ids = ["subnet-0a", "subnet-0b"] }
  }

  mock_data "aws_route53_zone" {
    defaults = { zone_id = "Z0000000000000000000" }
  }

  # The provider checks the form of an ARN at plan time, and a mock makes
  # random strings unless it is told what to answer.
  mock_resource "aws_iam_role" {
    defaults = { arn = "arn:aws:iam::000000000000:role/mock" }
  }

  mock_resource "aws_lb" {
    defaults = { arn = "arn:aws:elasticloadbalancing:ap-southeast-2:000000000000:loadbalancer/app/axum-skeleton/1" }
  }

  mock_resource "aws_lb_listener" {
    defaults = { arn = "arn:aws:elasticloadbalancing:ap-southeast-2:000000000000:listener/app/axum-skeleton/1/2" }
  }

  mock_resource "aws_lb_target_group" {
    defaults = { arn = "arn:aws:elasticloadbalancing:ap-southeast-2:000000000000:targetgroup/axum-skeleton-api/1" }
  }

  mock_resource "aws_ecs_task_definition" {
    defaults = { arn = "arn:aws:ecs:ap-southeast-2:000000000000:task-definition/axum-skeleton:1" }
  }

  mock_resource "aws_ecr_repository" {
    defaults = {
      arn            = "arn:aws:ecr:ap-southeast-2:000000000000:repository/axum-skeleton/api"
      repository_url = "000000000000.dkr.ecr.ap-southeast-2.amazonaws.com/axum-skeleton/api"
    }
  }
}

# The mock reports no zone, which skips the one-subnet-per-zone check.
override_data {
  target = module.platform.data.aws_subnet.zone
  values = { availability_zone = null }
}

# AWS reports the validation record at plan time. The mock does not.
override_resource {
  target = aws_acm_certificate.this
  values = {
    arn = "arn:aws:acm:ap-southeast-2:000000000000:certificate/7428087f-2b23-4393-82b8-8370b612e373"
    domain_validation_options = [{
      domain_name           = "api.example.test"
      resource_record_name  = "_abc.api.example.test."
      resource_record_type  = "CNAME"
      resource_record_value = "_def.acm-validations.aws."
    }]
  }
}

variables {
  region     = "ap-southeast-2"
  account_id = "000000000000"
  vpc_id     = "vpc-0abc"
  subnet_ids = ["subnet-0a", "subnet-0b"]
  zone_name  = "example.test"
  hostname   = "api.example.test"
}

run "plans_the_api" {
  command = plan

  assert {
    condition = (
      output.repository_url == "000000000000.dkr.ecr.ap-southeast-2.amazonaws.com/axum-skeleton/api" &&
      length(module.api.hostnames) == 1 &&
      module.api.hostnames[0] == "api.example.test"
    )
    error_message = "One service with a repository of its own, routed by the host name."
  }

  assert {
    condition     = aws_route53_record.api.name == "api.example.test" && aws_route53_record.certificate_validation.type == "CNAME"
    error_message = "The host name and the validation record are made in the zone."
  }

  assert {
    condition     = output.url == "https://api.example.test"
    error_message = "url is the host name over HTTPS."
  }
}

# The server must outlast the load balancer on an idle connection, and the
# task must be given the time its shutdown takes.
run "timings_agree" {
  command = plan

  assert {
    condition     = local.header_read_timeout > local.idle_timeout
    error_message = "AXUM_SKELETON_HEADER_READ_TIMEOUT must stay above the idle timeout of the load balancer."
  }

  assert {
    condition     = local.stop_timeout > local.shutdown_delay + local.shutdown_timeout + 1
    error_message = "stopTimeout must stay above the shutdown delay plus the shutdown timeout plus one second."
  }
}

run "rejects_host_name_outside_the_zone" {
  command = plan

  variables {
    hostname = "api.example.org"
  }

  expect_failures = [var.hostname]
}
