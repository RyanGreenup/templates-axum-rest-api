// Synthesizes the stack and asserts on the CloudFormation template. No
// credentials, and nothing is made: without the CDK command line, the lookups
// of the VPC and the zone answer with placeholders.

import { describe, expect, test } from "bun:test";
import { App } from "aws-cdk-lib";
import { Match, Template } from "aws-cdk-lib/assertions";
import {
  API_PORT,
  AxumSkeletonStack,
  type AxumSkeletonStackProps,
  HEADER_READ_TIMEOUT,
  IDLE_TIMEOUT,
  PROBE_PORT,
  SHUTDOWN_DELAY,
  SHUTDOWN_TIMEOUT,
  STOP_TIMEOUT,
} from "../lib/axum-skeleton-stack.ts";

const PROPS: AxumSkeletonStackProps = {
  env: { account: "000000000000", region: "ap-southeast-2" },
  name: "axum-skeleton",
  vpcId: "vpc-0abc",
  zoneName: "example.test",
  hostname: "api.example.test",
};

function synth(overrides: Partial<AxumSkeletonStackProps> = {}): Template {
  return Template.fromStack(new AxumSkeletonStack(new App(), "AxumSkeleton", { ...PROPS, ...overrides }));
}

describe("the timings", () => {
  test("the server outlasts the load balancer on an idle connection", () => {
    expect(HEADER_READ_TIMEOUT).toBeGreaterThan(IDLE_TIMEOUT);
  });

  test("the task is given the time its shutdown takes", () => {
    expect(STOP_TIMEOUT).toBeGreaterThan(SHUTDOWN_DELAY + SHUTDOWN_TIMEOUT + 1);
  });
});

describe("the stack", () => {
  const template = synth();

  test("runs one task, and starts the new one before the old one stops", () => {
    template.resourceCountIs("AWS::ECS::Service", 1);
    template.hasResourceProperties("AWS::ECS::Service", {
      DesiredCount: 1,
      LaunchType: "FARGATE",
      DeploymentConfiguration: {
        MinimumHealthyPercent: 100,
        MaximumPercent: 200,
        DeploymentCircuitBreaker: { Enable: true, Rollback: true },
      },
      NetworkConfiguration: { AwsvpcConfiguration: { AssignPublicIp: "ENABLED" } },
    });
  });

  test("gives the container what the server needs", () => {
    template.hasResourceProperties("AWS::ECS::TaskDefinition", {
      Cpu: "256",
      Memory: "512",
      RuntimePlatform: { CpuArchitecture: "X86_64", OperatingSystemFamily: "LINUX" },
      ContainerDefinitions: [
        Match.objectLike({
          Name: "api",
          ReadonlyRootFilesystem: true,
          StopTimeout: STOP_TIMEOUT,
          PortMappings: [
            { ContainerPort: API_PORT, Protocol: "tcp" },
            { ContainerPort: PROBE_PORT, Protocol: "tcp" },
          ],
          HealthCheck: Match.objectLike({ Command: ["CMD", "/usr/local/bin/axum-skeleton", "ready"] }),
          Environment: Match.arrayWith([
            { Name: "AXUM_SKELETON_HEADER_READ_TIMEOUT", Value: String(HEADER_READ_TIMEOUT) },
            { Name: "AXUM_SKELETON_SHUTDOWN_DELAY", Value: String(SHUTDOWN_DELAY) },
            { Name: "AXUM_SKELETON_SHUTDOWN_TIMEOUT", Value: String(SHUTDOWN_TIMEOUT) },
          ]),
        }),
      ],
    });
  });

  test("sends to the API port and checks health on the probe port", () => {
    template.hasResourceProperties("AWS::ElasticLoadBalancingV2::TargetGroup", {
      Port: API_PORT,
      Protocol: "HTTP",
      TargetType: "ip",
      HealthCheckPath: "/readyz",
      HealthCheckPort: String(PROBE_PORT),
      Matcher: { HttpCode: "200" },
    });
    template.hasResourceProperties("AWS::ECS::Service", {
      LoadBalancers: [Match.objectLike({ ContainerName: "api", ContainerPort: API_PORT })],
    });
  });

  test("lets only the load balancer reach the task, on the two ports", () => {
    const ingress = Object.values(template.findResources("AWS::EC2::SecurityGroupIngress")).map(
      (rule) => {
        const properties = rule.Properties as Record<string, unknown>;
        expect(properties.SourceSecurityGroupId).toBeDefined();
        expect(properties.CidrIp).toBeUndefined();
        return properties.FromPort;
      },
    );
    expect(ingress.sort()).toEqual([API_PORT, PROBE_PORT]);
  });

  test("routes the host name and answers 404 to any other", () => {
    template.hasResourceProperties("AWS::ElasticLoadBalancingV2::ListenerRule", {
      Priority: 100,
      Conditions: [{ Field: "host-header", HostHeaderConfig: { Values: ["api.example.test"] } }],
    });
    template.hasResourceProperties("AWS::ElasticLoadBalancingV2::Listener", {
      Port: 443,
      Protocol: "HTTPS",
      SslPolicy: "ELBSecurityPolicy-TLS13-1-2-2021-06",
      DefaultActions: [Match.objectLike({ Type: "fixed-response" })],
    });
    template.hasResourceProperties("AWS::ElasticLoadBalancingV2::Listener", {
      Port: 80,
      DefaultActions: [Match.objectLike({ Type: "redirect" })],
    });
  });

  test("keeps the idle timeout of the load balancer below that of the server", () => {
    template.hasResourceProperties("AWS::ElasticLoadBalancingV2::LoadBalancer", {
      Scheme: "internet-facing",
      LoadBalancerAttributes: Match.arrayWith([
        { Key: "idle_timeout.timeout_seconds", Value: String(IDLE_TIMEOUT) },
        { Key: "routing.http.drop_invalid_header_fields.enabled", Value: "true" },
      ]),
    });
  });

  test("makes the certificate and the host name in the zone", () => {
    template.hasResourceProperties("AWS::CertificateManager::Certificate", {
      DomainName: "api.example.test",
      ValidationMethod: "DNS",
    });
    template.hasResourceProperties("AWS::Route53::RecordSet", {
      Name: "api.example.test.",
      Type: "A",
    });
  });

  test("makes a repository whose tags never move", () => {
    template.hasResourceProperties("AWS::ECR::Repository", {
      RepositoryName: "axum-skeleton/api",
      ImageTagMutability: "IMMUTABLE",
    });
    template.hasOutput("RepositoryUrl", {});
  });
});

describe("the inputs", () => {
  test("an image from elsewhere needs no repository", () => {
    const template = synth({ image: "registry.example/axum-skeleton@sha256:abc" });
    template.resourceCountIs("AWS::ECR::Repository", 0);
    template.hasResourceProperties("AWS::ECS::TaskDefinition", {
      ContainerDefinitions: [Match.objectLike({ Image: "registry.example/axum-skeleton@sha256:abc" })],
    });
  });

  test("a host name outside the zone is refused", () => {
    expect(() => synth({ hostname: "api.example.org" })).toThrow("not example.test");
  });
});
