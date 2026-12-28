# 团队版生命周期 / Team License Lifecycle

> 适用：团队版到期、降级、续费、数据保留与导出。
> 原则：数据是客户的；到期只读不锁死；导出始终可用；删除前有明确保留期。

## 状态

| 状态 | 含义 | 写入 | 生成 | 导出 | 续费 |
|---|---|---|---|---|---|
| `active` | 正常 | ✅ | ✅ | ✅ | — |
| `grace` | 到期后宽限期（默认 7 天） | ❌ | ❌ | ✅ | ✅ |
| `expired` | 已到期，保留期内 | ❌ | ❌ | ✅ | ✅ |
| `archived` | 保留期结束，冷存储 | ❌ | ❌ | 管理员申请 | 需恢复 |
| `deleted` | 已删除 | ❌ | ❌ | ❌ | — |

建议保留期：到期后 30 天在线只读，再 90 天冷存储，之后删除。具体天数写进合同。

## 到期后的行为

### 管理员

- 登录后看到横幅：“团队版已到期，当前只读。数据保留至 YYYY-MM-DD。”
- 可以导出全部应用、版本、业务数据（`GET /api/export/migration`）。
- 可以续费，续费后立即恢复写入。
- 可以发起降级：导出迁移包 → 单机版导入。

### 普通员工

- 登录后看到横幅：“团队版已到期，当前只读。你可以导出自己的应用并切换到单机版，或联系管理员续费。”
- 可以导出自己拥有的应用和数据。
- 可以下载单机版客户端，导入自己的迁移包继续使用。
- 不自动把团队数据同步到员工电脑：数据量、权限、隐私、冲突都不适合自动做。

### 接口行为

- `POST /api/generate`：返回 `402 license_expired`
- `PUT /api/app/:id/data`：返回 `402 license_expired`
- `GET /api/export/migration`：保持可用
- `POST /api/import/migration`：保持可用（用于迁出）
- 登录、查看、导出：保持可用

## 降级到单机版

降级由客户选择，不自动执行：

1. 管理员在团队版导出迁移包。
2. 下载单机版客户端。
3. 单机版“设置 → 数据迁移 → 导入迁移包”。
4. 应用、版本、业务数据恢复到本地 SQLite。
5. 团队版保留只读，直到保留期结束。

普通员工只能导出自己的应用；管理员可以导出全部。导出包格式与单机版导入接口一致。

## 产品内提醒

- 到期前 30 天：站内提醒 + 邮件。
- 到期前 7 天：横幅 + 邮件。
- 到期前 1 天：横幅 + 邮件 + 导出指引。
- 到期当天：切换只读，显示保留截止日期。
- 保留期结束前 7 天：再次提醒导出。

## 免责声明模板（需律师审阅）

> 团队版服务到期后，平台将进入只读状态，并在合同约定的保留期内保留客户数据。客户应在到期前自行导出或备份数据。因客户未续费、未备份、服务器故障、网络中断、客户自行删除或其他非平台原因导致的数据丢失，平台不承担责任。平台在删除数据前应通过站内信或邮件提醒客户；客户可在保留期内申请导出。具体保留期、备份责任和赔偿上限以双方合同为准。

## 技术开关

`GET /api/license` 建议返回：

```json
{
  "valid": true,
  "state": "grace",
  "expire_at": 1827819498,
  "days_left": 7,
  "read_only": true,
  "can_export": true,
  "retention_until": "2027-01-15"
}
```

写入接口统一检查 `read_only`；导出和登录不检查。前端根据 `state` 显示横幅和按钮。

---

# Team License Lifecycle

> For expiry, downgrade, renewal, retention, and export.
> Principles: customer data belongs to the customer; expiry makes the system read-only, not locked; export always works; deletion has a clear retention window.

## States

| State | Meaning | Write | Generate | Export | Renew |
|---|---|---|---|---|---|
| `active` | Normal | ✅ | ✅ | ✅ | — |
| `grace` | Post-expiry grace (7 days by default) | ❌ | ❌ | ✅ | ✅ |
| `expired` | Expired, inside retention | ❌ | ❌ | ✅ | ✅ |
| `archived` | Retention ended, cold storage | ❌ | ❌ | Admin request | Restore first |
| `deleted` | Deleted | ❌ | ❌ | ❌ | — |

Suggested retention: 30 days online read-only, then 90 days cold storage, then deletion. Put the exact numbers in the contract.

## After expiry

### Admin

- Banner: “Team edition expired. Read-only. Data retained until YYYY-MM-DD.”
- Can export all apps, versions, and business data (`GET /api/export/migration`).
- Can renew; writes resume immediately.
- Can downgrade: export a migration package, then import it into Standalone.

### Members

- Banner: “Team edition expired. Read-only. Export your apps and switch to Standalone, or contact your admin to renew.”
- Can export apps they own.
- Can download the Standalone client and import their package.
- Team data is not pushed to employee machines automatically: volume, permissions, privacy, and conflicts make that unsafe.

### API behavior

- `POST /api/generate`: `402 license_expired`
- `PUT /api/app/:id/data`: `402 license_expired`
- `GET /api/export/migration`: stays available
- `POST /api/import/migration`: stays available (for migration out)
- Login, read, and export stay available

## Downgrade to Standalone

Customer-initiated, never automatic:

1. Admin exports the migration package from Team.
2. Download the Standalone client.
3. Standalone “Settings → Migration → Import package”.
4. Apps, versions, and business data land in local SQLite.
5. Team stays read-only until retention ends.

Members export only their own apps; admins export everything. The package format matches the Standalone import API.

## In-product reminders

- 30 days before expiry: in-app + email.
- 7 days before: banner + email.
- 1 day before: banner + email + export guide.
- Expiry day: switch to read-only, show retention deadline.
- 7 days before retention ends: remind again to export.

## Disclaimer template (legal review required)

> After the Team edition expires, the platform becomes read-only and retains customer data for the retention period stated in the contract. The customer is responsible for exporting or backing up data before expiry. The platform is not liable for data loss caused by non-renewal, missing backups, server failure, network interruption, customer deletion, or other causes outside the platform. The platform will notify the customer by in-app message or email before deleting data; the customer may request an export during the retention period. The exact retention period, backup responsibilities, and liability cap are governed by the contract.

## Technical switches

`GET /api/license` should return:

```json
{
  "valid": true,
  "state": "grace",
  "expire_at": 1827819498,
  "days_left": 7,
  "read_only": true,
  "can_export": true,
  "retention_until": "2027-01-15"
}
```

Write endpoints check `read_only`; login and export do not. The frontend renders banners and buttons from `state`.
