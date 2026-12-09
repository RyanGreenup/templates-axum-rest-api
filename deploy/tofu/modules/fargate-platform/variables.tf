# Validate inputs at plan time against ELBv2, ECS, EC2 and ACM constraints.
# Descriptions list allowed values because the language server cannot complete them.
#
# The inputs whose allowed values come from AWS (ssl_policy, idle_timeout,
# client_keep_alive, desync_mitigation_mode, container_insights and tags) are
# generated in variables.gen.tf by `just gen`.

variable "name" {
  description = "Cluster and load balancer name, such as mw-prod. Use at most 32 lowercase letters, digits and single hyphens. Start with a letter, do not end with a hyphen, and do not start with internal- or sg-."
  type        = string

  # ELBv2 LoadBalancerName: at most 32 alphanumerics or hyphens, not
  # beginning or ending with a hyphen. ECS clusterName accepts the same.
  validation {
    condition     = can(regex("^[a-z]([a-z0-9]|-[a-z0-9]){0,31}$", var.name)) && length(var.name) <= 32
    error_message = "name is a-z, 0-9 and single hyphens, starts with a letter, does not end with a hyphen, and is at most 32 long."
  }

  # ELBv2 refuses a load balancer name starting internal-; EC2 refuses a
  # security group name starting sg- (the module names one NAME-alb).
  validation {
    condition     = !startswith(var.name, "internal-") && !startswith(var.name, "sg-")
    error_message = "name cannot start with internal- (reserved by ELB) or sg- (reserved for security group IDs)."
  }
}

variable "vpc_id" {
  description = "VPC the load balancer and the sites' tasks run in, as vpc-<hex>."
  type        = string

  validation {
    condition     = can(regex("^vpc-[0-9a-f]+$", var.vpc_id))
    error_message = "vpc_id is a VPC ID, vpc- then hexadecimal."
  }
}

variable "subnet_ids" {
  description = "Public subnet IDs (subnet-<hex>) for the load balancer. Supply at least two in vpc_id, each in a different Availability Zone. Sites also use these unless they supply their own."
  type        = list(string)

  # ELBv2 requires subnets in at least two Availability Zones. The load
  # balancer checks their VPC and zones after looking them up.
  validation {
    condition = (
      length(distinct(var.subnet_ids)) >= 2 &&
      length(distinct(var.subnet_ids)) == length(var.subnet_ids) &&
      alltrue([for s in var.subnet_ids : can(regex("^subnet-[0-9a-f]+$", s))])
    )
    error_message = "subnet_ids holds at least two different subnet IDs, each subnet- then hexadecimal."
  }
}

variable "certificate_arn" {
  description = "Issued ACM certificate ARN for the HTTPS listener: arn:aws:acm:REGION:ACCOUNT:certificate/ID. The caller handles validation, which depends on DNS."
  type        = string

  validation {
    condition     = can(regex("^arn:aws[a-z-]*:acm:[a-z0-9-]+:[0-9]{12}:certificate/[0-9a-f-]+$", var.certificate_arn))
    error_message = "certificate_arn is an ACM certificate ARN: arn:aws:acm:REGION:ACCOUNT:certificate/ID."
  }
}

variable "additional_certificate_arns" {
  description = "Additional issued ACM certificate ARNs for SNI, in the same form as certificate_arn. Supply one per site domain not covered by the default certificate. Defaults to none."
  type        = list(string)
  default     = []
  nullable    = false

  validation {
    condition = (
      alltrue([for a in var.additional_certificate_arns : can(regex("^arn:aws[a-z-]*:acm:[a-z0-9-]+:[0-9]{12}:certificate/[0-9a-f-]+$", a))]) &&
      length(distinct(var.additional_certificate_arns)) == length(var.additional_certificate_arns) &&
      !contains(var.additional_certificate_arns, var.certificate_arn)
    )
    error_message = "additional_certificate_arns are distinct ACM certificate ARNs, not including certificate_arn."
  }
}

