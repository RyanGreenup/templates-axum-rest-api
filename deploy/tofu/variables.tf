# What differs between one deployment and the next. What the server needs
# to run correctly is not a variable: it is in main.tf, with the reason.

variable "region" {
  description = "AWS region of every resource, such as ap-southeast-2. The certificate is made here too: a load balancer takes one from its own region only."
  type        = string
}

variable "account_id" {
  description = "The 12-digit AWS account to deploy into. The provider stops if the credentials belong to another one."
  type        = string

  validation {
    condition     = can(regex("^[0-9]{12}$", var.account_id))
    error_message = "account_id is 12 digits."
  }
}

variable "name" {
  description = "Name of the cluster, the load balancer and the service, and the prefix of every other resource name. Default \"axum-skeleton\"."
  type        = string
  default     = "axum-skeleton"
}

variable "vpc_id" {
  description = "An existing VPC, as vpc-<hex>."
  type        = string
}

variable "subnet_ids" {
  description = "Public subnets of vpc_id, as subnet-<hex>: at least two, each in its own Availability Zone. The load balancer and the task both run in these."
  type        = list(string)
}

variable "zone_name" {
  description = "An existing public Route 53 hosted zone, such as example.com. The certificate is validated in it and the host name is made in it."
  type        = string
}

variable "hostname" {
  description = "Host name of the API, such as api.example.com: zone_name itself or a name under it, in lower case."
  type        = string

  validation {
    condition     = var.hostname == var.zone_name || endswith(var.hostname, ".${var.zone_name}")
    error_message = "hostname is zone_name or a name under it."
  }
}

variable "image" {
  description = "Full reference of the image to start from, best with a digest: registry/axum-skeleton@sha256:.... Null makes an ECR repository NAME/api and starts from its `bootstrap` tag, which you push. Default null."
  type        = string
  default     = null
}

variable "cpu_architecture" {
  description = "Architecture the image was built for: \"X86_64\" \"ARM64\". `just docker-build` builds for the machine it runs on. Default \"X86_64\"."
  type        = string
  default     = "X86_64"
}

variable "force_delete" {
  description = "Let a destroy delete the ECR repository while it holds images. Turn on only for a throwaway deployment. Default false."
  type        = bool
  default     = false
}

variable "tags" {
  description = "Tags for every resource, added to the default ones of the provider."
  type        = map(string)
  default     = {}
}
