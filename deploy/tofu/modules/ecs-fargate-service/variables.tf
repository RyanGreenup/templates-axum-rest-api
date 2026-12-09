# Inputs use ECS, ELB and IAM argument names. Container fields use ECS
# container definition names. Descriptions list allowed values for language
# servers that cannot complete them.
#
# AWS-derived inputs (cpu, memory, runtime_platform, task_role_policies and
# log_retention_days) are generated in variables.gen.tf by `just gen`.

# ---------------------------------------------------------------------------
# Where it runs (required)
# ---------------------------------------------------------------------------

variable "name" {
  description = "Service name, task definition family and resource name prefix, such as elo-prod. Use a-z, 0-9 and single hyphens. Start with a letter and do not end with a hyphen. Use at most 20 characters so target group names (NAME-CONTAINER) fit within 32."
  type        = string

  validation {
    condition     = can(regex("^[a-z]([a-z0-9]|-[a-z0-9]){0,19}$", var.name)) && length(var.name) <= 20
    error_message = "name is a-z, 0-9 and single hyphens, starts with a letter, does not end with a hyphen, and is at most 20 long."
  }
}

variable "cluster" {
  description = "ARN of the ECS cluster the service runs on."
  type        = string
}

variable "vpc_id" {
  description = "VPC of the tasks, the target groups and the task security group."
  type        = string
}

variable "subnets" {
  description = "Subnets of the tasks, as in the service's network_configuration."
  type        = list(string)

  validation {
    condition     = length(var.subnets) >= 1
    error_message = "subnets holds at least one subnet."
  }
}

variable "assign_public_ip" {
  description = "Assign each task a public address. Use true in public subnets without a NAT gateway so tasks can pull images and reach AWS APIs. Use false in private subnets. Default true."
  type        = bool
  default     = true
  nullable    = false
}

variable "listener_arn" {
  description = "HTTPS listener the load_balancers rules are added to. Needed only with load_balancers."
  type        = string
  default     = null
}

variable "load_balancer_security_group_id" {
  description = "Load balancer security group allowed into each load_balancers container port. Required only with load_balancers."
  type        = string
  default     = null
}

# ---------------------------------------------------------------------------
# Task size
# ---------------------------------------------------------------------------

variable "desired_count" {
  description = "Initial task count, a whole number from 0. Default 1. After creation, a release owns the count and OpenTofu ignores it."
  type        = number
  default     = 1

  validation {
    condition     = var.desired_count >= 0 && floor(var.desired_count) == var.desired_count
    error_message = "desired_count is a whole number from 0."
  }
}

variable "release_owns_task_definition" {
  description = "If true, a release pipeline registers task definition revisions with new image digests, and OpenTofu creates only the first. If false, OpenTofu rolls out every task definition change it makes. Default true."
  type        = bool
  default     = true
  nullable    = false
}

# ---------------------------------------------------------------------------
# Containers
# ---------------------------------------------------------------------------

variable "containers" {
  description = <<-EOT
    Containers in the task, keyed by container name. Use a-z, 0-9 and single
    hyphens, start with a letter, and use at most 11 characters. The key names
    the ECR repository NAME/KEY and target group NAME-KEY. ELB limits target
    group names to 32 characters. Fields are ECS container definition fields.
    At least one container must be essential.

      image         full image reference. Null creates ECR repository NAME/KEY
                    and starts from its `bootstrap` tag for a release to replace.
      essential     stop the task when this container stops. Default true.
      command       replaces the image's command.
      cpu, memory   a share of the task: cpu units from 0, memory MiB from 6.
                    Together they stay within the task's. Default: shared.
      portMappings  [{ containerPort = 1 to 65535, protocol = "tcp" "udp" }].
                    The containers share one network, so a port is used once.
      healthCheck   { command = ["CMD", "exe", ...] or ["CMD-SHELL", "line"],
                      interval = 5 to 300 (default 15), timeout = 2 to 120
                      (default 5), retries = 1 to 10 (default 5),
                      startPeriod = 0 to 300 (default 60) }
      dependsOn     [{ containerName, condition = "START" "HEALTHY"
                      "COMPLETE" "SUCCESS" }]. HEALTHY needs a healthCheck on
                    that container; COMPLETE and SUCCESS wait for one that
                    exits, so it must not be essential.
      environment   variable name ([A-Za-z_][A-Za-z0-9_]*) to value, such as
                    { DATABASE_HOST = module.db.address }.
      secrets       variable name to a Secrets Manager valueFrom, ARN:KEY::,
                    such as "$${module.db.master_user_secret_arn}:password::".
                    The execution role may read every secret named here.
      readonlyRootFilesystem
                    mount the root file system read-only. Default: the
                    ECS default, writable.
      stopTimeout   seconds between SIGTERM and SIGKILL when the task stops,
                    2 to 120. Default: the Fargate default, 30.
  EOT
  type = map(object({
    image     = optional(string)
    essential = optional(bool, true)
    command   = optional(list(string))
    cpu       = optional(number)
    memory    = optional(number)
    portMappings = optional(list(object({
      containerPort = number
      protocol      = optional(string, "tcp")
    })), [])
    healthCheck = optional(object({
      command     = list(string)
      interval    = optional(number, 15)
      timeout     = optional(number, 5)
      retries     = optional(number, 5)
      startPeriod = optional(number, 60)
    }))
    dependsOn = optional(list(object({
      containerName = string
      condition     = string
    })), [])
    environment = optional(map(string), {})
    secrets     = optional(map(string), {})

    readonlyRootFilesystem = optional(bool)
    stopTimeout            = optional(number)
  }))

  validation {
    condition     = length(var.containers) > 0
    error_message = "Give at least one container."
  }

  # These names satisfy ECS, ECR and ELB limits, including the 32-character
  # target group limit with a name of up to 20 characters and a hyphen.
  validation {
    condition     = alltrue([for k in keys(var.containers) : can(regex("^[a-z]([a-z0-9]|-[a-z0-9]){0,10}$", k)) && length(k) <= 11])
    error_message = "Container keys are a-z, 0-9 and single hyphens, start with a letter, do not end with a hyphen, and are at most 11 long."
  }

  # ECS: all tasks must have at least one essential container.
  validation {
    condition     = anytrue([for c in values(var.containers) : c.essential])
    error_message = "At least one container is essential."
  }

  # ECS PortMapping: containerPort 1 to 65535, protocol tcp or udp; awsvpc
  # tasks share one network, so a port is used once.
  validation {
    condition = (
      alltrue(flatten([for c in values(var.containers) : [for p in c.portMappings :
        try(p.containerPort >= 1 && p.containerPort <= 65535 && floor(p.containerPort) == p.containerPort, false) && contains(["tcp", "udp"], p.protocol)
      ]])) &&
      length(flatten([for c in values(var.containers) : [for p in c.portMappings : p.containerPort]])) ==
      length(distinct(flatten([for c in values(var.containers) : [for p in c.portMappings : p.containerPort]])))
    )
    error_message = "portMappings containerPort is a whole number from 1 to 65535 and protocol tcp or udp, and no two mappings use the same port."
  }

  # ECS: the containers' cpu and memory fit within the task's. Docker needs
  # at least 6 MiB for a container.
  validation {
    condition = (
      alltrue([for c in values(var.containers) : c.cpu == null || try(c.cpu >= 0 && floor(c.cpu) == c.cpu, false)]) &&
      alltrue([for c in values(var.containers) : c.memory == null || try(c.memory >= 6 && floor(c.memory) == c.memory, false)]) &&
      sum(concat([0], [for c in values(var.containers) : coalesce(c.cpu, 0)])) <= var.cpu &&
      sum(concat([0], [for c in values(var.containers) : coalesce(c.memory, 0)])) <= var.memory
    )
    error_message = "Container cpu is a whole number from 0 and memory from 6 MiB, and together they fit within the task's cpu and memory."
  }

  # ECS HealthCheck: the command starts with CMD or CMD-SHELL; interval 5 to
  # 300, timeout 2 to 120, retries 1 to 10 and startPeriod 0 to 300.
  validation {
    condition = alltrue([for c in values(var.containers) : c.healthCheck == null || try(
      length(c.healthCheck.command) >= 2 && contains(["CMD", "CMD-SHELL"], c.healthCheck.command[0]) &&
      c.healthCheck.interval >= 5 && c.healthCheck.interval <= 300 &&
      c.healthCheck.timeout >= 2 && c.healthCheck.timeout <= 120 &&
      c.healthCheck.retries >= 1 && c.healthCheck.retries <= 10 &&
      c.healthCheck.startPeriod >= 0 && c.healthCheck.startPeriod <= 300,
      false,
    )])
    error_message = "healthCheck.command is [\"CMD\", ...] or [\"CMD-SHELL\", \"...\"], interval 5 to 300, timeout 2 to 120, retries 1 to 10 and startPeriod 0 to 300."
  }

  # ECS stopTimeout: Fargate takes 2 to 120 seconds.
  validation {
    condition     = alltrue([for c in values(var.containers) : c.stopTimeout == null || try(c.stopTimeout >= 2 && c.stopTimeout <= 120 && floor(c.stopTimeout) == c.stopTimeout, false)])
    error_message = "stopTimeout is a whole number of seconds from 2 to 120."
  }

  # The ECS ContainerCondition enum.
  validation {
    condition     = alltrue(flatten([for c in values(var.containers) : [for d in c.dependsOn : contains(["START", "HEALTHY", "COMPLETE", "SUCCESS"], d.condition)]]))
    error_message = "dependsOn condition is START, HEALTHY, COMPLETE or SUCCESS."
  }

  # Accept portable environment names and Secrets Manager ARNs, optionally
  # with a JSON key (ARN:KEY::). RDS-managed secret names start with rds!
  # (rds!db-UUID). Values unknown at plan time are checked at apply.
  validation {
    condition = alltrue([for c in values(var.containers) :
      alltrue([for n in concat(keys(c.environment), keys(c.secrets)) : can(regex("^[A-Za-z_][A-Za-z0-9_]*$", n))]) &&
      alltrue([for v in values(c.secrets) : can(regex("^arn:aws[a-z-]*:secretsmanager:[a-z0-9-]+:[0-9]{12}:secret:[A-Za-z0-9/_+=.@!-]+(:[A-Za-z0-9_.-]*:[A-Za-z0-9_-]*:[A-Za-z0-9-]*)?$", v))])
    ])
    error_message = "environment and secrets names are [A-Za-z_][A-Za-z0-9_]*, and each secrets value is a Secrets Manager valueFrom: ARN or ARN:KEY::."
  }
}

variable "load_balancers" {
  description = <<-EOT
    Load-balanced containers, keyed by container name. Each gets a target
    group, a listener rule on listener_arn and a service load_balancer block.
    Default none.

      container_port  port the target group sends to. Default: the
                      container's first portMappings containerPort.
      host_header     host names routed here, 1 to 5, each at most 128 of
                      a-z, 0-9, "-", ".", "*" and "?", with a "." and only
                      letters after the last one.
      priority        listener rule priority, 1 to 50000, unique on the
                      listener: give each service its own range.
      health_check    { path = "/" then printable ASCII, at most 1024
                        (default "/"), matcher = HTTP codes within 200 to
                        499: "200", "200,204" or "200-399" (default
                        "200-399"), port = a containerPort of the container,
                        for a health endpoint that is not on container_port
                        (default: container_port) }
  EOT
  type = map(object({
    container_port = optional(number)
    host_header    = list(string)
    priority       = number
    health_check = optional(object({
      path    = optional(string, "/")
      matcher = optional(string, "200-399")
      port    = optional(number)
    }), {})
  }))
  default  = {}
  nullable = false

  validation {
    condition     = alltrue([for k in keys(var.load_balancers) : contains(keys(var.containers), k)])
    error_message = "Each load_balancers key is the name of a container."
  }

  # ELBv2 permits at most 5 host-header values, each up to 128 characters.
  # Use lowercase because comparison ignores case.
  validation {
    condition = alltrue([for lb in values(var.load_balancers) :
      length(lb.host_header) >= 1 && length(lb.host_header) <= 5 &&
      alltrue([for h in lb.host_header : length(h) <= 128 && can(regex("^[a-z0-9*?-][a-z0-9.*?-]*\\.[a-z]+$", h))])
    ])
    error_message = "host_header holds 1 to 5 host names, each at most 128 of a-z, 0-9, -, ., * and ?, with a . and only letters after the last one."
  }

  # The ELBv2 RulePriority range; two rules on a listener cannot share one.
  validation {
    condition = (
      alltrue([for lb in values(var.load_balancers) : lb.priority >= 1 && lb.priority <= 50000 && floor(lb.priority) == lb.priority]) &&
      length(distinct([for lb in values(var.load_balancers) : lb.priority])) == length(var.load_balancers)
    )
    error_message = "priority is a whole number from 1 to 50000, different for each load balancer entry."
  }

  # ELBv2 HealthCheckPath (length 1 to 1024, starts with /, printable ASCII)
  # and Matcher HttpCode (200 to 499 for an Application Load Balancer).
  validation {
    condition = alltrue([for lb in values(var.load_balancers) :
      length(lb.health_check.path) <= 1024 && can(regex("^/[\\x21-\\x7e]*$", lb.health_check.path)) &&
      can(regex("^[0-9]{3}(-[0-9]{3}|(,[0-9]{3})*)$", lb.health_check.matcher)) &&
      alltrue([for code in regexall("[0-9]{3}", lb.health_check.matcher) : tonumber(code) >= 200 && tonumber(code) <= 499])
    ])
    error_message = "health_check.path starts with / and is at most 1024 printable ASCII characters, and health_check.matcher is 200 to 499 as \"200\", \"200,204\" or \"200-399\"."
  }

  # The target group checks that the container maps this health check port.
  validation {
    condition = alltrue([for lb in values(var.load_balancers) :
      lb.health_check.port == null || try(lb.health_check.port >= 1 && lb.health_check.port <= 65535 && floor(lb.health_check.port) == lb.health_check.port, false)
    ])
    error_message = "health_check.port is a whole number from 1 to 65535."
  }
}

# ---------------------------------------------------------------------------
# Permissions, data and logs
# ---------------------------------------------------------------------------

variable "force_delete" {
  description = "Delete ECR repositories even if they contain images. Enable only for throwaway environments. Default false."
  type        = bool
  default     = false
  nullable    = false
}

variable "tags" {
  description = "Tags for every resource."
  type        = map(string)
  default     = {}
  nullable    = false
}
