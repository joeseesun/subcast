# crates/subcast-core/src · 核心库
> L2 | [上级](../../../AGENTS.md)

- [agents.rs](agents.rs) 向模型调用层提供隔离的文本会话。
- [ai.rs](ai.rs) 输出翻译、导读、问答和收听画像。
- [db.rs](db.rs) 提供查询和事务写入，恢复时只插入缺失单集。
- [feeds.rs](feeds.rs) 解析订阅和单集，提取小宇宙媒体地址。
- [net.rs](net.rs) 提供 HTTP 客户端与显式代理地址。
- [ops.rs](ops.rs) 提供订阅、单集、字幕和媒体操作。
- [sync.rs](sync.rs) 合并订阅、独立单集引用、进度与内容。
- [sync/](sync/AGENTS.md) 校验并恢复收藏与进度引用的独立单集。

[PROTOCOL]: Update this header on change, then check AGENTS.md
