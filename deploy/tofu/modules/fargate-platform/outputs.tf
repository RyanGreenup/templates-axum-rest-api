# Pass this whole object to the fargate-app module's `platform` input.
output "platform" {
  description = "What a fargate-app needs from the platform."
  value = {
    cluster_arn           = aws_ecs_cluster.this.arn
    vpc_id                = var.vpc_id
    subnet_ids            = var.subnet_ids
    https_listener_arn    = aws_lb_listener.https.arn
    alb_security_group_id = aws_security_group.alb.id
  }
}

output "alb_dns_name" {
  description = "Point each site hostname at this name (CNAME or alias)."
  value       = aws_lb.this.dns_name
}

output "alb_zone_id" {
  description = "Hosted zone of the load balancer, for Route 53 alias records."
  value       = aws_lb.this.zone_id
}

output "cluster_name" {
  value = aws_ecs_cluster.this.name
}
