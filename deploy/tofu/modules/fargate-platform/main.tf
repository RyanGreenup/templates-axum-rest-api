# Each environment shares one cluster and public load balancer across sites.
# The fargate-app module adds host-header rules for each site.
#
# The caller supplies the VPC and a validated certificate ARN.
# DNS records, certificate validation, and WAF are outside this module.

terraform {
  required_version = ">= 1.8.0"

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
}

data "aws_vpc" "this" {
  id = var.vpc_id
}

# Find the supplied subnets in the VPC for the load balancer precondition.
data "aws_subnets" "in_vpc" {
  filter {
    name   = "vpc-id"
    values = [var.vpc_id]
  }

  filter {
    name   = "subnet-id"
    values = var.subnet_ids
  }
}

# Look up each subnet's Availability Zone for the load balancer precondition.
data "aws_subnet" "zone" {
  for_each = toset(var.subnet_ids)

  id = each.value
}

resource "aws_ecs_cluster" "this" {
  name = var.name

  setting {
    name  = "containerInsights"
    value = var.container_insights
  }

  tags = var.tags
}

resource "aws_security_group" "alb" {
  name        = "${var.name}-alb"
  description = "Public load balancer for ${var.name}"
  vpc_id      = var.vpc_id

  tags = merge(var.tags, { Name = "${var.name}-alb" })
}

resource "aws_vpc_security_group_ingress_rule" "alb_ipv4" {
  for_each = toset(["80", "443"])

  security_group_id = aws_security_group.alb.id
  description       = "Public web traffic"
  cidr_ipv4         = "0.0.0.0/0"
  ip_protocol       = "tcp"
  from_port         = tonumber(each.value)
  to_port           = tonumber(each.value)
}

# The fargate-app module permits this security group to reach each task port.
resource "aws_vpc_security_group_egress_rule" "alb" {
  security_group_id = aws_security_group.alb.id
  description       = "To tasks in the VPC"
  cidr_ipv4         = data.aws_vpc.this.cidr_block
  ip_protocol       = "tcp"
  from_port         = 1
  to_port           = 65535
}

resource "aws_lb" "this" {
  name                       = var.name
  load_balancer_type         = "application"
  internal                   = false
  subnets                    = var.subnet_ids
  security_groups            = [aws_security_group.alb.id]
  drop_invalid_header_fields = true
  idle_timeout               = var.idle_timeout
  client_keep_alive          = var.client_keep_alive
  desync_mitigation_mode     = var.desync_mitigation_mode

  tags = var.tags

  lifecycle {
    # ELBv2 permits one subnet per Availability Zone. AWS reports every zone.
    # Mocked tests skip the check when no zones are reported.
    precondition {
      condition = (
        alltrue([for s in data.aws_subnet.zone : s.availability_zone == null]) ||
        length(distinct([for s in data.aws_subnet.zone : s.availability_zone])) == length(var.subnet_ids)
      )
      error_message = "subnet_ids has two subnets in one Availability Zone; ELB takes one subnet per zone."
    }

    # ELBv2 Subnets: all in the load balancer's VPC.
    precondition {
      condition     = length(data.aws_subnets.in_vpc.ids) == length(var.subnet_ids)
      error_message = "Every subnet in subnet_ids must exist and be in vpc_id."
    }
  }
}

resource "aws_lb_listener" "http" {
  load_balancer_arn = aws_lb.this.arn
  port              = 80
  protocol          = "HTTP"

  default_action {
    type = "redirect"

    redirect {
      protocol    = "HTTPS"
      port        = "443"
      status_code = "HTTP_301"
    }
  }

  tags = var.tags
}

resource "aws_lb_listener" "https" {
  load_balancer_arn = aws_lb.this.arn
  port              = 443
  protocol          = "HTTPS"
  ssl_policy        = var.ssl_policy
  certificate_arn   = var.certificate_arn

  # A hostname no site claims.
  default_action {
    type = "fixed-response"

    fixed_response {
      content_type = "text/plain"
      message_body = "Not found"
      status_code  = "404"
    }
  }

  tags = var.tags
}

# Further certificates, one per site domain; the listener picks by SNI.
resource "aws_lb_listener_certificate" "extra" {
  for_each = toset(var.additional_certificate_arns)

  listener_arn    = aws_lb_listener.https.arn
  certificate_arn = each.value
}
