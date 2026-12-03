# 团队版部署模式 / Team Deployment Modes

> 适用：单机版升级团队版、私有化交付、客户服务器部署。
> 目标：客户只提供一台服务器，PG 由部署包自动拉起，客户端只负责访问和迁移。

## 三种模式

| 模式 | 适合 | 谁部署 | 数据位置 | 推荐度 |
|---|---|---|---|---|
| 客户服务器 + 一键脚本 | 大多数企业 | 客户 IT 或我方远程 | 客户内网 / 云主机 | ★★★★★ |
| 我方托管 | 没有 IT 的小客户 | 我方 | 我方云 | ★★★ |
| 管理员电脑转服务端 | 临时演示 | 客户管理员 | 管理员电脑 | ★（不用于生产） |

### 1. 客户服务器 + 一键脚本（推荐）

客户准备一台服务器：2C4G 起步，数据盘单独挂载，内网或云主机均可。

```bash
curl -fsSL https://get.your-domain.com/install.sh | bash -s -- \
  --domain aiapp.customer.com \
  --license LICENSE_TOKEN
```

脚本负责：

1. 检查 Docker / Compose。
2. 生成 `.env`：`DATABASE_URL`、`AUTH_SECRET`、`ADMIN_PASSWORD`、`PUBLIC_BASE_URL`。
3. 拉起 PostgreSQL 容器和 `aiapp-server` 容器。
4. 初始化数据库和管理员账号。
5. 输出访问地址、管理员账号、备份命令。

客户不需要单独安装 PostgreSQL，PG 是部署包的一部分。

### 2. 我方托管

适合没有 IT 的小客户。客户只拿客户端和账号，服务器、PG、备份、升级由我方负责。合同里写清楚数据位置、备份周期和导出方式。

### 3. 管理员电脑转服务端

只用于演示。管理员电脑关机、休眠、IP 变化、没有备份，都会导致团队不可用。生产环境不要选。

## Docker Compose 参考

```yaml
services:
  db:
    image: postgres:16
    environment:
      POSTGRES_DB: aiapp
      POSTGRES_USER: aiapp
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
    volumes:
      - pgdata:/var/lib/postgresql/data
  app:
    image: registry.example.com/aiapp-server:1.0.0
    environment:
      DATABASE_URL: postgres://aiapp:${POSTGRES_PASSWORD}@db:5432/aiapp
      AUTH_SECRET: ${AUTH_SECRET}
      ADMIN_PASSWORD: ${ADMIN_PASSWORD}
      PUBLIC_BASE_URL: https://aiapp.customer.com
      AIAPP_ENFORCE_LICENSE: "true"
      AIAPP_LICENSE: ${AIAPP_LICENSE}
    ports:
      - "8080:8080"
    depends_on:
      - db
volumes:
  pgdata:
```

## 升级流程

1. 客户购买团队版，生成 license。
2. 在客户服务器执行部署脚本。
3. 客户端设置里选“团队版”，填服务器地址。
4. 用管理员账号登录，首次登录改密码。
5. 创建组织，邀请成员，分配角色。
6. 客户端“设置 → 数据迁移”导出迁移包。
7. 团队版导入迁移包，检查应用、版本、业务数据。
8. 验收：登录、权限、应用、数据、备份、license。

## 组织、权限、数据

- **管理员**：部署时生成，首次登录强制改密码。
- **组织**：一个团队一个 org，成员通过邀请加入。
- **角色**：`admin` 管成员和设置，`member` 使用自己的应用。
- **应用归属**：个人空间或组织空间；分享范围 `private / org / public`。
- **数据隔离**：`org_id + app_id + user_id`，统一库按行隔离。
- **迁移映射**：单机本地用户 → 团队管理员；本地应用 owner → 管理员，org → 新建组织。

## 备份与升级

- 每天 `pg_dump` + 对象存储备份。
- 升级前先备份，再拉新镜像，`docker compose up -d`。
- 迁移包只用于单机 → 团队，不用于日常备份。

## 常见问题

- **客户端连不上**：检查服务器地址、端口、防火墙、反向代理。
- **登录后没有组织**：管理员先创建组织，再邀请成员。
- **导入失败**：检查迁移包 `schema_version`，确认服务端版本不低于导出端。
- **PG 写入报错**：确认使用支持 PostgreSQL 占位符适配的版本（`?` → `$1...$n`）。

---

# Team Deployment Modes

> For standalone → Team upgrades, private delivery, and customer-server deployments.
> Goal: the customer provides one server; the package starts PostgreSQL; the client only connects and migrates.

## Three modes

| Mode | Best for | Who deploys | Data location | Recommended |
|---|---|---|---|---|
| Customer server + one-line script | Most enterprises | Customer IT or remote delivery | Customer network / cloud | ★★★★★ |
| Hosted by us | Small customers without IT | Us | Our cloud | ★★★ |
| Admin laptop as server | Demos only | Customer admin | Admin laptop | ★ (not for production) |

### 1. Customer server + one-line script (recommended)

Provide one server: 2 vCPU / 4 GB RAM minimum, separate data disk, on-prem or cloud.

```bash
curl -fsSL https://get.your-domain.com/install.sh | bash -s -- \
  --domain aiapp.customer.com \
  --license LICENSE_TOKEN
```

The script:

1. Checks Docker / Compose.
2. Generates `.env`: `DATABASE_URL`, `AUTH_SECRET`, `ADMIN_PASSWORD`, `PUBLIC_BASE_URL`.
3. Starts PostgreSQL and `aiapp-server` containers.
4. Initializes the database and admin account.
5. Prints the URL, admin account, and backup command.

The customer does not install PostgreSQL separately; it ships with the deployment package.

### 2. Hosted by us

For small customers without IT. The customer gets the client and an account; we run the server, PostgreSQL, backups, and upgrades. The contract states data location, backup cadence, and export rights.

### 3. Admin laptop as server

Demos only. Sleep, shutdown, changing IPs, and no backups make it unsuitable for production.

## Upgrade flow

1. Customer buys Team, generates a license.
2. Run the deployment script on the customer server.
3. In the client, choose “Team” and enter the server URL.
4. Sign in as admin; change the password on first login.
5. Create an organization, invite members, assign roles.
6. In the client, “Settings → Migration” exports a package.
7. Import the package into Team; verify apps, versions, and business data.
8. Acceptance: login, permissions, apps, data, backup, license.

## Organizations, permissions, data

- **Admin**: created at deploy time; forced password change on first login.
- **Organization**: one org per team; members join by invitation.
- **Roles**: `admin` manages members and settings; `member` uses their own apps.
- **App ownership**: personal space or organization space; share scope `private / org / public`.
- **Data isolation**: `org_id + app_id + user_id`, row-level in one database.
- **Migration mapping**: standalone local user → team admin; app owner → admin; org → newly created organization.

## Backup and upgrade

- Daily `pg_dump` plus object-storage backup.
- Back up before upgrades, pull the new image, then `docker compose up -d`.
- Migration packages are for standalone → Team, not for daily backups.

## Troubleshooting

- **Client cannot connect**: check server URL, port, firewall, reverse proxy.
- **No organization after login**: the admin creates one, then invites members.
- **Import fails**: check `schema_version`; the server must be at least as new as the exporter.
- **PostgreSQL write errors**: confirm the build includes the `?` → `$1...$n` placeholder adapter.
