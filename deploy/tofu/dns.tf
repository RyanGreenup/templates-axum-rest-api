# The certificate of the load balancer and the host name of the API, both in
# a hosted zone that exists already.

data "aws_route53_zone" "this" {
  name         = var.zone_name
  private_zone = false
}

resource "aws_acm_certificate" "this" {
  domain_name       = var.hostname
  validation_method = "DNS"

  tags = var.tags

  # Replace the certificate before deleting the old one when the hostname changes.
  lifecycle {
    create_before_destroy = true
  }
}

locals {
  # One name on the certificate, so one record proves control of it.
  validation = one(aws_acm_certificate.this.domain_validation_options)
}

resource "aws_route53_record" "certificate_validation" {
  zone_id = data.aws_route53_zone.this.zone_id
  name    = local.validation.resource_record_name
  type    = local.validation.resource_record_type
  ttl     = 60
  records = [local.validation.resource_record_value]

  # ACM asks for the same record each time it issues for this name.
  allow_overwrite = true
}

# The listener uses this ARN, so it waits for ACM to issue the certificate.
resource "aws_acm_certificate_validation" "this" {
  certificate_arn         = aws_acm_certificate.this.arn
  validation_record_fqdns = [aws_route53_record.certificate_validation.fqdn]
}

# An alias works at the zone apex and costs no query. The load balancer has
# only IPv4 addresses, so there is no AAAA record.
resource "aws_route53_record" "api" {
  zone_id = data.aws_route53_zone.this.zone_id
  name    = var.hostname
  type    = "A"

  alias {
    name                   = module.platform.alb_dns_name
    zone_id                = module.platform.alb_zone_id
    evaluate_target_health = true
  }
}
