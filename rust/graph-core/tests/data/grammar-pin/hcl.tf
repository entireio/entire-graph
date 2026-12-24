# Valid HCL constructs that the pinned grammar must keep.
# pin: block dynamic.tag
# pin: block locals
# pin: block module.network
# pin: block output.bucket
# pin: block resource.aws_s3_bucket.logs
# pin: block terraform
# pin: block variable.region
terraform {
  required_version = ">= 1.5"
}

variable "region" {
  type    = string
  default = "us-east-1"
}

locals {
  name = "pin-${var.region}"
}

resource "aws_s3_bucket" "logs" {
  bucket = local.name
  dynamic "tag" {
    for_each = { a = 1 }
    content {
      key = tag.key
    }
  }
}

module "network" {
  source = "./network"
}

output "bucket" {
  value = aws_s3_bucket.logs.id
}
