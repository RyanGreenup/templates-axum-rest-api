terraform {
  # 1.10+ for S3-native state locking (use_lockfile in backend.hcl).
  required_version = ">= 1.10"

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }

  # The bucket and the region are per account and stay out of the
  # repository: `tofu init -backend-config=backend.hcl`.
  backend "s3" {
    key = "axum-skeleton/terraform.tfstate"
  }
}
