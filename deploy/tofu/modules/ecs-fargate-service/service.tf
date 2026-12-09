resource "aws_security_group" "task" {
  name        = "${var.name}-task"
  description = "Tasks of ${var.name}"
  vpc_id      = var.vpc_id
  tags        = merge(var.tags, { Name = "${var.name}-task" })
}

resource "aws_vpc_security_group_ingress_rule" "task_from_alb" {
  for_each = var.load_balancers

  security_group_id            = aws_security_group.task.id
  description                  = "Load balancer to ${each.key}"
  referenced_security_group_id = var.load_balancer_security_group_id
  ip_protocol                  = "tcp"
  from_port                    = local.container_port[each.key]
  to_port                      = local.container_port[each.key]
}

resource "aws_vpc_security_group_ingress_rule" "task_health_from_alb" {
  for_each = local.health_check_port

  security_group_id            = aws_security_group.task.id
  description                  = "Load balancer health checks to ${each.key}"
  referenced_security_group_id = var.load_balancer_security_group_id
  ip_protocol                  = "tcp"
  from_port                    = each.value
  to_port                      = each.value
}

# Image pulls, logs, secrets, S3 and the database.
resource "aws_vpc_security_group_egress_rule" "task" {
  security_group_id = aws_security_group.task.id
  description       = "All outbound"
  cidr_ipv4         = "0.0.0.0/0"
  ip_protocol       = "-1"
}

resource "aws_lb_target_group" "this" {
  for_each = var.load_balancers

  name                 = "${var.name}-${each.key}"
  vpc_id               = var.vpc_id
  target_type          = "ip"
  protocol             = "HTTP"
  port                 = local.container_port[each.key]
  deregistration_delay = 30

  health_check {
    path                = each.value.health_check.path
    port                = try(local.health_check_port[each.key], "traffic-port")
    matcher             = each.value.health_check.matcher
    interval            = 15
    timeout             = 5
    healthy_threshold   = 2
    unhealthy_threshold = 4
  }

  tags = var.tags

  lifecycle {
    precondition {
      condition = contains(
        [for p in var.containers[each.key].portMappings : p.containerPort],
        local.container_port[each.key],
      )
      error_message = "load_balancers.${each.key} sends to a port the container does not map; add it to the container's portMappings."
    }

    precondition {
      condition = each.value.health_check.port == null || contains(
        [for p in var.containers[each.key].portMappings : p.containerPort],
        each.value.health_check.port,
      )
      error_message = "load_balancers.${each.key} health-checks a port the container does not map; add it to the container's portMappings."
    }

    precondition {
      condition     = var.listener_arn != null && var.load_balancer_security_group_id != null
      error_message = "load_balancers needs listener_arn and load_balancer_security_group_id."
    }
  }
}

resource "aws_lb_listener_rule" "this" {
  for_each = var.load_balancers

  listener_arn = var.listener_arn
  priority     = each.value.priority

  condition {
    host_header {
      values = each.value.host_header
    }
  }

  action {
    type             = "forward"
    target_group_arn = aws_lb_target_group.this[each.key].arn
  }

  tags = var.tags
}

# ignore_changes cannot depend on a variable. Keep both service variants
# in step except for their ignored attributes.
resource "aws_ecs_service" "this" {
  count = var.release_owns_task_definition ? 1 : 0

  name            = var.name
  cluster         = var.cluster
  task_definition = aws_ecs_task_definition.this.arn
  desired_count   = var.desired_count
  launch_type     = "FARGATE"

  # The new task passes its health checks before the old one stops.
  deployment_minimum_healthy_percent = 100
  deployment_maximum_percent         = 200
  health_check_grace_period_seconds  = length(var.load_balancers) > 0 ? 300 : null

  deployment_circuit_breaker {
    enable   = true
    rollback = true
  }

  network_configuration {
    subnets          = var.subnets
    security_groups  = [aws_security_group.task.id]
    assign_public_ip = var.assign_public_ip
  }

  dynamic "load_balancer" {
    for_each = var.load_balancers
    content {
      target_group_arn = aws_lb_target_group.this[load_balancer.key].arn
      container_name   = load_balancer.key
      container_port   = local.container_port[load_balancer.key]
    }
  }

  depends_on = [aws_lb_listener_rule.this]

  tags = var.tags

  lifecycle {
    ignore_changes = [task_definition, desired_count]
  }
}

resource "aws_ecs_service" "managed" {
  count = var.release_owns_task_definition ? 0 : 1

  name            = var.name
  cluster         = var.cluster
  task_definition = aws_ecs_task_definition.this.arn
  desired_count   = var.desired_count
  launch_type     = "FARGATE"

  deployment_minimum_healthy_percent = 100
  deployment_maximum_percent         = 200
  health_check_grace_period_seconds  = length(var.load_balancers) > 0 ? 300 : null

  deployment_circuit_breaker {
    enable   = true
    rollback = true
  }

  network_configuration {
    subnets          = var.subnets
    security_groups  = [aws_security_group.task.id]
    assign_public_ip = var.assign_public_ip
  }

  dynamic "load_balancer" {
    for_each = var.load_balancers
    content {
      target_group_arn = aws_lb_target_group.this[load_balancer.key].arn
      container_name   = load_balancer.key
      container_port   = local.container_port[load_balancer.key]
    }
  }

  depends_on = [aws_lb_listener_rule.this]

  tags = var.tags

  lifecycle {
    ignore_changes = [desired_count]
  }
}
