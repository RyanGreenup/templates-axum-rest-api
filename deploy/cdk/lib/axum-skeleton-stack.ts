// The `axum-skeleton` API on AWS: one Fargate task behind a public Application Load
// Balancer, with a certificate and a host name. The same deployment as
// `deploy/tofu`, written with the AWS CDK.
//
// The VPC and the hosted zone exist already and are looked up by ID and by
// name.
//
// The load balancer terminates TLS. The server has no limit per client: put
// AWS WAF on the load balancer before this takes traffic you do not trust.

import { CfnOutput, Duration, RemovalPolicy, Stack, type StackProps } from "aws-cdk-lib";
import { Certificate, CertificateValidation } from "aws-cdk-lib/aws-certificatemanager";
import { Port, SubnetType, Vpc } from "aws-cdk-lib/aws-ec2";
import { Repository, TagMutability, TagStatus } from "aws-cdk-lib/aws-ecr";
import {
  Cluster,
  ContainerImage,
  CpuArchitecture,
  FargateService,
  FargateTaskDefinition,
  LogDrivers,
  OperatingSystemFamily,
  Protocol as EcsProtocol,
} from "aws-cdk-lib/aws-ecs";
import {
  ApplicationLoadBalancer,
  ApplicationProtocol,
  ListenerAction,
  ListenerCondition,
  SslPolicy,
} from "aws-cdk-lib/aws-elasticloadbalancingv2";
import { LogGroup, RetentionDays } from "aws-cdk-lib/aws-logs";
import { ARecord, HostedZone, RecordTarget } from "aws-cdk-lib/aws-route53";
import { LoadBalancerTarget } from "aws-cdk-lib/aws-route53-targets";
import type { Construct } from "constructs";

/** Define the task container name. */
export const CONTAINER = "api";

/** Define the API port. See ENV in the Dockerfile for both ports. */
export const API_PORT = 3000;
export const PROBE_PORT = 3001;

/**
 * Define the server header read timeout in seconds.
 *
 * See the table in README.md. `test/axum-skeleton-stack.test.ts` checks the timing
 * relationships described below.
 */
export const HEADER_READ_TIMEOUT = 75;
export const SHUTDOWN_DELAY = 5;
export const SHUTDOWN_TIMEOUT = 20;

/** Define the load balancer idle timeout in seconds. */
export const IDLE_TIMEOUT = 60;

/** Define the seconds ECS waits between SIGTERM and SIGKILL. */
export const STOP_TIMEOUT = 30;

/** Describe deployment-specific stack settings. */
export interface AxumSkeletonStackProps extends StackProps {
  /**
   * Name of the cluster, the load balancer and the service, and the prefix of
   * every other resource name.
   */
  readonly name: string;
  /** An existing VPC, as vpc-<hex>, with public subnets in two Availability Zones. */
  readonly vpcId: string;
  /** An existing public Route 53 hosted zone, such as example.com. */
  readonly zoneName: string;
  /** Host name of the API, such as api.example.com: the zone or a name under it. */
  readonly hostname: string;
  /**
   * Define the full image reference, preferably with a digest.
   *
   * If omitted, the stack creates an ECR repository NAME/api and uses `imageTag`.
   */
  readonly image?: string;
  /** Tag to run from the repository of the stack. Default "bootstrap". */
  readonly imageTag?: string;
  /** Architecture the image was built for. Default X86_64. */
  readonly cpuArchitecture?: "X86_64" | "ARM64";
}

export class AxumSkeletonStack extends Stack {
  constructor(scope: Construct, id: string, props: AxumSkeletonStackProps) {
    super(scope, id, props);

    const { name, hostname, zoneName } = props;
    if (hostname !== zoneName && !hostname.endsWith(`.${zoneName}`)) {
      throw new Error(`hostname ${hostname} is not ${zoneName} or a name under it`);
    }

    const vpc = Vpc.fromLookup(this, "Vpc", { vpcId: props.vpcId });
    const zone = HostedZone.fromLookup(this, "Zone", { domainName: zoneName });

    // DNS validates the certificate in the zone. Deployment waits for ACM
    // to issue it before the listener uses it.
    const certificate = new Certificate(this, "Certificate", {
      domainName: hostname,
      validation: CertificateValidation.fromDns(zone),
    });

    const cluster = new Cluster(this, "Cluster", { clusterName: name, vpc });

    // --- The load balancer ---------------------------------------------------

    const loadBalancer = new ApplicationLoadBalancer(this, "LoadBalancer", {
      loadBalancerName: name,
      vpc,
      vpcSubnets: { subnetType: SubnetType.PUBLIC },
      internetFacing: true,
      dropInvalidHeaderFields: true,
      // The load balancer must close idle connections before
      // AXUM_SKELETON_HEADER_READ_TIMEOUT, or it can send requests on closed connections.
      idleTimeout: Duration.seconds(IDLE_TIMEOUT),
    });

    loadBalancer.addRedirect();

    const listener = loadBalancer.addListener("Https", {
      port: 443,
      protocol: ApplicationProtocol.HTTPS,
      certificates: [certificate],
      // TLS 1.2 and 1.3.
      sslPolicy: SslPolicy.RECOMMENDED_TLS,
      // A host name that is not the one of the API.
      defaultAction: ListenerAction.fixedResponse(404, {
        contentType: "text/plain",
        messageBody: "Not found",
      }),
    });

    // --- The image -----------------------------------------------------------

    let image: ContainerImage;
    let repository: Repository | undefined;
    if (props.image === undefined) {
      repository = new Repository(this, "Repository", {
        repositoryName: `${name}/${CONTAINER}`,
        // A tag names one image for ever, so a rollback gets what it asks for.
        imageTagMutability: TagMutability.IMMUTABLE,
        imageScanOnPush: true,
        // Deleting the stack keeps the images.
        removalPolicy: RemovalPolicy.RETAIN,
        lifecycleRules: [
          {
            rulePriority: 1,
            description: "Delete untagged images after a week",
            tagStatus: TagStatus.UNTAGGED,
            maxImageAge: Duration.days(7),
          },
          {
            rulePriority: 2,
            description: "Keep the 20 newest images, enough to roll back",
            tagStatus: TagStatus.ANY,
            maxImageCount: 20,
          },
        ],
      });
      image = ContainerImage.fromEcrRepository(repository, props.imageTag ?? "bootstrap");
    } else {
      image = ContainerImage.fromRegistry(props.image);
    }

    // --- The task ------------------------------------------------------------

    // The smallest Fargate size. The server uses a few MiB.
    const taskDefinition = new FargateTaskDefinition(this, "TaskDefinition", {
      family: name,
      cpu: 256,
      memoryLimitMiB: 512,
      runtimePlatform: {
        operatingSystemFamily: OperatingSystemFamily.LINUX,
        cpuArchitecture:
          props.cpuArchitecture === "ARM64" ? CpuArchitecture.ARM64 : CpuArchitecture.X86_64,
      },
    });

    taskDefinition.addContainer(CONTAINER, {
      containerName: CONTAINER,
      image,

      // Only the API port gets a listener rule. The probe port exposes
      // /metrics and is not open to clients.
      portMappings: [
        { containerPort: API_PORT, protocol: EcsProtocol.TCP },
        { containerPort: PROBE_PORT, protocol: EcsProtocol.TCP },
      ],

      // ECS does not read HEALTHCHECK from the image, so repeat it here.
      // The image has no shell, so invoke the binary directly.
      healthCheck: {
        command: ["CMD", "/usr/local/bin/axum-skeleton", "ready"],
        interval: Duration.seconds(10),
        timeout: Duration.seconds(5),
        retries: 3,
        startPeriod: Duration.seconds(5),
      },

      // The image holds one binary and the server writes no file.
      readonlyRootFilesystem: true,

      // ECS removes the task from the target group before SIGTERM. Shutdown
      // takes up to the delay plus the timeout plus one second.
      // This timeout must exceed that sum.
      stopTimeout: Duration.seconds(STOP_TIMEOUT),

      // Not set: AXUM_SKELETON_HOST and the two ports, which the image sets, and
      // AXUM_SKELETON_MAX_CONNECTIONS. Fargate gives a task 65535 file descriptors,
      // so the default of 1000 connections fits, unlike on Kubernetes.
      environment: {
        AXUM_SKELETON_HEADER_READ_TIMEOUT: String(HEADER_READ_TIMEOUT),
        AXUM_SKELETON_SHUTDOWN_DELAY: String(SHUTDOWN_DELAY),
        AXUM_SKELETON_SHUTDOWN_TIMEOUT: String(SHUTDOWN_TIMEOUT),
      },

      // One log line per request goes to stderr.
      logging: LogDrivers.awsLogs({
        streamPrefix: CONTAINER,
        logGroup: new LogGroup(this, "LogGroup", {
          logGroupName: `/ecs/${name}/${CONTAINER}`,
          retention: RetentionDays.ONE_MONTH,
          removalPolicy: RemovalPolicy.DESTROY,
        }),
      }),
    });

    // --- The service ---------------------------------------------------------

    const service = new FargateService(this, "Service", {
      serviceName: name,
      cluster,
      taskDefinition,

      // Users live in process memory, so tasks have separate state. Deployments
      // temporarily run two tasks. Move state out of the process before raising
      // this count and adding autoscaling.
      desiredCount: 1,
      minHealthyPercent: 100,
      maxHealthyPercent: 200,

      // A deployment whose tasks do not become healthy goes back to the last
      // one that did.
      circuitBreaker: { rollback: true },

      // Without a NAT gateway, the task needs a public address to pull images
      // and write logs. Its security group allows inbound traffic from the
      // load balancer only.
      vpcSubnets: { subnetType: SubnetType.PUBLIC },
      assignPublicIp: true,

      healthCheckGracePeriod: Duration.seconds(60),
    });

    listener.addTargets("Api", {
      targetGroupName: `${name}-${CONTAINER}`,
      priority: 100,
      conditions: [ListenerCondition.hostHeaders([hostname])],
      protocol: ApplicationProtocol.HTTP,
      port: API_PORT,
      targets: [
        service.loadBalancerTarget({ containerName: CONTAINER, containerPort: API_PORT }),
      ],
      deregistrationDelay: Duration.seconds(30),

      // Check the probe port to avoid replacing tasks at the API connection
      // limit. See "Probes and shutdown" in README.md.
      healthCheck: {
        path: "/readyz",
        port: String(PROBE_PORT),
        healthyHttpCodes: "200",
        interval: Duration.seconds(15),
        timeout: Duration.seconds(5),
        healthyThresholdCount: 2,
        unhealthyThresholdCount: 4,
      },
    });

    // `addTargets` lets the load balancer in on the API port. The health
    // check goes to another port, and needs a rule of its own.
    service.connections.allowFrom(
      loadBalancer,
      Port.tcp(PROBE_PORT),
      "Load balancer health checks",
    );

    // --- The host name -------------------------------------------------------

    // An alias, not a CNAME: it costs no query, and it works at the apex of
    // the zone. The load balancer has IPv4 addresses only, so there is no
    // AAAA.
    new ARecord(this, "HostName", {
      zone,
      recordName: hostname,
      target: RecordTarget.fromAlias(new LoadBalancerTarget(loadBalancer)),
    });

    // --- Outputs -------------------------------------------------------------

    new CfnOutput(this, "Url", {
      description: "Where the API answers, once a task is healthy.",
      value: `https://${hostname}`,
    });
    if (repository !== undefined) {
      new CfnOutput(this, "RepositoryUrl", {
        description: "ECR repository to push the image to.",
        value: repository.repositoryUri,
      });
    }
    new CfnOutput(this, "ClusterName", {
      description: "ECS cluster of the service.",
      value: cluster.clusterName,
    });
    new CfnOutput(this, "ServiceName", {
      description: "ECS service of the API.",
      value: service.serviceName,
    });
    new CfnOutput(this, "TaskDefinitionFamily", {
      description: "Family of the task definition.",
      value: taskDefinition.family,
    });
  }
}
