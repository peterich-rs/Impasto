# Impasto Benchmark 重构审查报告

**评审结论　修改后实施。每次正式测量都从一次完整的 App 启动开始，走完覆盖 12 种布局的连续用户旅程，给出一个整体结果。** 页面、动作和帧是定位问题的线索。用户可以在总览中自由体验任意页面，正式成绩必须来自完整旅程。

审查基准为 Impasto `2c514e57`，范围包括原方案第 0–8 节、全量运行要求及[参考视频](https://x.com/purcelldev/status/2134634930844074066/video/1)。本文评审设计可行性。代码摘录均来自当前仓库，建议的 CLI、事件协议、场景和门禁尚待实现。

[设计取舍](#decisions) · [完整旅程](#journey) · [13 项 P1 和 2 项 P2](#findings) · [落地结构](#design) · [测量与门禁](#metrics) · [实施顺序](#delivery) · [核验结果](#checks)

<a id="decisions"></a>

## 1. 需要先确定的设计取舍

| 议题 | 审查建议 | 这样能回答的问题 |
|---|---|---|
| 正式基准 | 一个 App、一个入口、一个完整剧本、一份全局结果 | 用户连续操作时整体是否流畅 |
| 页面组织 | 保留 3×4 总览和 12 个可交互页面，增加页面之间可实际点击的业务链接 | 返回后滚动位置、选择和数据是否一致 |
| 计时范围 | 从启动到回访、再到收尾，保留首次挂载、回收、转场和 GC | 首次进入和跨页切换有没有显著卡顿 |
| 驱动方式 | 用真实输入驱动并校验业务结果，单独标识输入注入层级 | 剧本是否真的经过命中测试、手势竞争与惯性 |
| 离线程目标 | 保留六通道和滚动程序，限定可证明的接管区间 | 阻塞期间屏幕内容能否继续按期变化 |
| 诊断 | 记录全程时间线和最差帧，底层专项测试留在工程验证层 | 退化来自输入、UI、Raster、交接还是资源回收 |
| 迁移 | 同步迁移调用方并删除旧 App 基准入口，保留独立 Motion Lab | 新结果是否可复现，原有引用是否可用 |

**最重要的验收边界**　把滚动联动放到 Raster，能减少逐帧 UI 求值。默认 macOS 宿主仍可能因主线程阻塞而收不到显示回调，惯性撞边和列表换窗也可能要求 UI 参与。建议保留“不改 vsync 所有权协议”的范围，同时把“任意 JS 负载下保证 120 Hz”改成实测目标。若发布环境的强隔离属于硬要求，需要把宿主线程配置和运动阶段交接纳入工程范围。

<a id="journey"></a>

## 2. 一次完整运行应该发生什么

### 2.1 总览与真正的应用生命周期

参考视频为 15 秒、60 fps 的竖屏演示。约 1.82 秒高亮 Grid，5.45 秒展示 Sheet，7.27 秒展示 Push，9.09 秒展示 Paging Feed，14.55 秒展示 Stretchy Header。视频给出 12 种布局的顺序、标注和逐格演示节奏。业务数据、Liquid Glass、复杂输入和持续负载来自本次扩展设计。建议使用名称 **Impasto Benchmark — 12 iOS Layouts & Motion**，避免被理解成 iOS 12 系统版本适配。

| 第一列 | 第二列 | 第三列 |
|---|---|---|
| 01 List · List | 02 Grid · LazyVGrid | 03 Carousel · ScrollView(.horizontal) |
| 04 Tab Bar · TabView | 05 Sheet · .sheet | 06 Push · NavigationStack |
| 07 Sticky Header · pinnedViews | 08 Paging Feed · .paging | 09 Bento · Grid |
| 10 Form · Form | 11 Card Stack · DragGesture | 12 Stretchy Header · .visualEffect |

总览保留 12 张轻量手机预览、主题色轮廓、聚焦弹簧和逐格微动效。离开总览时停止预览时钟并释放预览资源。应用外壳、路由、共享业务状态和缓存继续存活。切换期间前后页按实际转场需要共同存在，转场完成后按导航栈和容器策略保留或回收。禁止测试器在页间清缓存、强制 GC、重建根节点或重开 VM，也无需让 12 个完整页面始终在后台绘制。

建议先用原案的 1220×840 桌面窗口容纳控制区，正式测量固定手机逻辑视口并记录倍率。可从 390×844 pt 开始评估，窗口高度不足时应扩大窗口或另定能完整容纳的固定尺寸。禁止静默裁切、缩放或更改布局宽度。手动体验可以响应窗口变化，正式运行要验证实际内容视口。

### 2.2 贯穿全程的业务旅程

建议以同一个工作区里的消息、媒体、关注对象和个人资料连接页面。总览顺序遵循视频，正式剧本按业务关系导航。下面的每一行都接续上一行的实例和状态。验收证据用于判断整趟旅程是否有效。

| 路径 | 实际输入与同时发生的工作 | 必须留下的可验证结果 |
|---|---|---|
| 启动 → 总览 → 收件箱 | 首次绘制、聚焦预览、点击进入、输入搜索词、切换未读与附件、快速滚动、左右滑动邮件行。滚动中插入新邮件 | 首帧与首次可交互时间可分辨。已读状态、置顶和归档正确。记录一封仍存在的邮件 ID 与可见锚点 |
| 邮件附件 → Grid | 从预览条打开相册，多选、收藏、切换 3→4→2→3 列、筛选和恢复。插画重绘与布局重排重叠 | 所选媒体 ID 和收藏计数一致。返回邮件时附件状态和阅读位置正确 |
| 收藏 → Carousel → Tab Bar | 横向快甩、反向吸附、边界回拉、点击 GET。进入 Today，滚过玻璃底栏，依次进入 Explore、Library、Search，输入关键词后返回 | 当前卡片、分页和推荐内容一致。Library 可找到已收藏媒体，Search 返回确定结果，Today 保留锚点 |
| Today 地点 → Sheet | 点地图标记、拖到中档与大档、滚动内层评论、半途反向、快速下甩 | 抽屉与背景同步，内层滚动不误关抽屉，关闭后背景恢复，点击区域正确 |
| 地点关联项目 → Push | 工作区、项目、任务、成员共四层。勾选子任务，慢拖 25% 取消，再拖 60% 提交，连续返回 | 取消时栈深不变，提交只弹一层。任务状态跨页面保留，前后页视差与输入位置一致 |
| 成员目录 → Sticky Header | 连续跨越至少 20 组，拖动侧边索引、过滤、切换关注。同时刷新可见数据 | 当前吸顶组、索引和跳转目标一致，过滤后无过期头部，关注对象能在下一页找到 |
| 关注 → Paging Feed | 连续切换至少 8 页并回滑、双击点赞、收藏、展开文案、开关评论 | 对应内容 ID、点赞与收藏正确，抽屉关闭后可继续翻页，离屏波形停绘 |
| 活动 → Bento → Form | 波形局部刷新，切换范围、展开卡片、滚动，再进入设置。联动开关、滑杆、步进器、分段、辅助控件、折叠诊断、输入校验与重置 | 时间范围与指标匹配。父级禁用有效，预览即时更新，主题或刷新设置回到仪表盘后仍生效 |
| 推荐 → Card Stack | 拖动取消、左甩、旧卡飞出期间抓住新顶卡右甩、Undo，再打开推荐专辑 | 计数、顶卡身份和撤销次序正确，旧卡动画完成不会清除新卡的手势状态 |
| 专辑 → Stretchy Header | 下拉并释放、上甩折叠、切歌、回顶。播放状态与封面、紧凑导航联动 | 看到负 PaintY、回弹、正向滚动和标题变换。回到资料库时正在播放曲目一致 |
| 回访 → 总览 → 下一轮 | 回访 Library、邮件与相册，验证之前的操作，再回总览。切换主题并继续下一轮 | 跨页状态、锚点和主题正确。记录同一检查点的资源数，确认已退出页面不再产生持续回调 |

这里的业务连接是建议的实现方案。实现时要为每一条跳转提供可见入口和返回路径，避免自动脚本直接替换根组件。数据使用固定种子与稳定 ID。下一轮选择新的对象，或通过正常用户动作撤销上一轮的变更，避免第二轮因项目已经收藏或邮件已经删除而跳过工作。

### 2.3 Standard、Heavy 和长跑

- **Standard** 覆盖完整路径。沿用原案的 1,500 封邮件、600 项媒体、24×16 分组数据、60 张循环卡片等规模。
- **Heavy** 走相同路径，提高到 4,500 封邮件、1,800 项媒体、48×24 分组和 18 张仪表卡。按场景指定 Canvas 频率、内容复杂度和玻璃覆盖面积。各组实际数量写进运行记录，避免统一乘三破坏原案中不同的扩容比例。
- **长跑** 在同一进程内循环完整旅程。建议把持续时间定义为最短运行时间，到时走完当前轮再结束。用总览回访点对比多轮资源变化，保留业务数据和缓存的自然演进。
- **独立重复** 每次重复从新进程启动并完成全程，用于评估运行间波动。新进程不代表磁盘缓存已清空，报告需注明缓存条件。独立重复与同进程多轮分别统计。

<a id="findings"></a>

## 3. 需要修改的设计与代码证据

P1 表示会使目标无法兑现、结果失真或出现状态错误。P2 表示需要补充的验证和迁移工作。以下现状是仓库已存在的行为，风险指原方案沿用这些行为时可能发生的问题。

| 审查范围 | 编号 | 评审时优先核对的证据 |
|---|---|---|
| 全量运行与输入 | 01–04 | 同一入口、全程采样、失败不可写基线、真实事件回放 |
| 线程与合成资格 | 05–08 | 显示回调、运动交接、完整页面阻塞原因、整帧回退 |
| 运动图正确性 | 09–11 | 输入唯一性、快照失效、换窗历史和提交顺序 |
| 交互和测量 | 12–13 | 速度单位、手势结果、阻塞区间内的变化帧 |
| 生命周期和迁移 | 14–15 | 同一回访点的存活量、调用方与构建一致性 |

### [P1] 01　应用入口分叉会让自动化绕过真实外壳

当前手动入口挂载 BenchHub，自动入口单独挂载 JankBench。原案增加独立 entries 和场景选择器，仍然允许跳过启动、总览、路由及回访。

[`examples/bench/src/main.tsx` · L80](../../examples/bench/src/main.tsx#L80)

```tsx
mount(() => <BenchHub />);
```

`examples/bench/src/jank.tsx` · L1-L4（审查基准 `2c514e57`，重构后已移除）

```tsx
import { mount } from "impasto";
import { JankBench } from "./jank-view";

mount(() => <JankBench autoDrive />);
```

**建议**　正式模式只打包同一个 `main.tsx`，只调用一次 `mount`。把页面注册表用于导航、展示和诊断。删除正式入口上的 `--scenario`、逐页启动、逐页预算和逐页基线。自动化通过同一应用的事件通道启动旅程。完整性验证应拒绝中途 VM 重建、旅程缺页和跳过返回路径。

### [P1] 02　丢弃每页开头的帧会隐藏最昂贵的操作

当前采集器按日志抵达 Python 的时间划窗，并丢弃各窗口前一秒。将其复制到 12 个 3.2 秒窗口，会排除约 12 秒、即 31.25% 的名义总时长，集中漏掉页面首帧、文本排版、着色器准备和转场。

[`examples/bench/jank/jank.py` · L207-L209](../../examples/bench/jank/jank.py#L207-L209)

```python
if series_path.is_file():
    warmup_ms = 1000.0
    for line in series_path.read_text(encoding="utf-8").splitlines():
```

[`examples/bench/jank/jank.py` · L220-L223](../../examples/bench/jank/jank.py#L220-L223)

```python
for name, start_ms, end_ms in windows:
    if start_ms + warmup_ms <= wall_ms <= end_ms:
        result["frames"].setdefault(name, []).append(row)
        break
```

**建议**　采用连续时间线。从进程启动开始保留所有帧，单列启动、交互、转场和自然静止区间。各页面只添加标签。全程计算一次分布，任何跨页间隔都必须有归属。若单独展示稳态数据，保留包含首次成本的全局结果。

### [P1] 03　不完整或异常的运行可能被写入基线

现有 `run_once` 末尾只强制检查首帧。汇总代码跨运行汇集已有样本，缺失的一次运行可能被其他运行掩盖。`--write` 又在 `check` 之前返回，基线仅按平台区分。

[`examples/bench/jank/jank.py` · L225-L228](../../examples/bench/jank/jank.py#L225-L228)

```python
if "startup" not in result:
    sys.stderr.write("".join(log[-50:]))
    raise SystemExit("jank run failed to emit impasto::startup first_frame")
return result
```

[`examples/bench/jank/jank.py` · L363-L370](../../examples/bench/jank/jank.py#L363-L370)

```python
baselines = json.loads(BASELINE.read_text(encoding="utf-8")) if BASELINE.exists() else {}
target = "macos" if sys.platform == "darwin" else sys.platform
if args.write:
    baselines[target] = now
    BASELINE.parent.mkdir(parents=True, exist_ok=True)
    BASELINE.write_text(json.dumps(baselines, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {target} baseline to {BASELINE.relative_to(REPO)}", file=sys.stderr)
    return 0
```

**建议**　逐次验证启动、输入序列、页面覆盖、业务断言、结束标记、采样完整性及进程退出原因。验证失败时返回非零并保留诊断，禁止写基线。基线首次创建也要通过完整性和绝对门槛。兼容基线存在时先报告回归，再决定是否允许更新。写入采用原子替换，保留之前的版本。

### [P1] 04　自动操作缺少经过输入系统的实际路径

旧脚本按帧调用 `scrollTo`。该 API 会钳制滚动位置，顶部传负数无法制造真实下拉。`fire.pointer` 等能力由 [测试运行器](../../crates/cli/src/testing/mod.rs#L40-L48) 提供，正式 bundle 不能直接假设它们可用。

`examples/bench/src/jank-view.tsx` · L113-L119（审查基准 `2c514e57`，重构后已移除）

```tsx
    scrollOffset = 0;
    scrollDir = 1;
  }
  controller.scrollTo(0, scrollOffset, false);
  return true;
},
{ frameRate: "high", respectReduceMotion: false },
```

[`crates/engine/src/tree/scroll/program.rs` · L80-L88](../../crates/engine/src/tree/scroll/program.rs#L80-L88)

```rust
let y = if axis.allows_y() {
    y.clamp(0.0, max_y.max(0.0))
} else {
    oy
};
if (ox - x).abs() < f32::EPSILON && (oy - y).abs() < f32::EPSILON {
    cancel_scroll_motion(tree, id);
    super::tick::sync_scroll_phase(tree, id);
    return Ok(());
```

**建议**　将剧本移到应用级，由宿主测试驱动或外部回放发送输入。通过正常焦点和编辑路径输入搜索词。手势包含带时间戳的按下、移动、抬起和取消。断言命中目标、滚动量、页面状态和手势结果。直接调用业务函数只用于手动展示辅助，不计作真实输入覆盖。

### [P1] 05　默认 macOS 宿主与 80 ms 卡顿期间持续 120 Hz 的承诺相冲突

在 macOS 14+ 的窗口 CADisplayLink 路径中，窗口显示回调运行于 AppKit 主线程，默认 JS 会迁移到该线程。独立 UI 开关受调试断言限制。

[`crates/embedder/src/macos/app.rs` · L669-L676](../../crates/embedder/src/macos/app.rs#L669-L676)

```rust
let embedder_launch =
    if cfg!(debug_assertions) && std::env::var("IMPASTO_DEDICATED_UI").as_deref() == Ok("1") {
        // Keep script callbacks off AppKit's display-link run loop for scheduling experiments.
        EmbedderLaunch::Session(factory)
    } else {
        // SAFETY: The factory keeps the shaper, VM and log callback in the JS session.
        unsafe { EmbedderLaunch::migrating(factory) }
    };
```

[`crates/embedder/src/macos/vsync.rs` · L99-L106](../../crates/embedder/src/macos/vsync.rs#L99-L106)

```rust
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WindowTargetState]
    struct WindowTarget;

    // SAFETY: NSObject methods are inherited. The callback stays on AppKit's main run loop.
    unsafe impl NSObjectProtocol for WindowTarget {}
```

即使 Raster 已拿到程序，主线程被同步回调占住时仍可能缺少新的显示回调。现有 [Motion Lab](../../examples/bench/README.md#motion-lab) 记录了同类现象，其历史调试数据不能当作新 App 的发布性能。

**建议**　默认 Release 作为真实用户体验基线。独立 UI Debug 只验证机制，开启与关闭合成器的对照在相同构建和线程配置内完成，均走完整旅程。若要在发布环境承诺强隔离，另行设计并验证宿主线程方案。报告必须显示实际线程配置、显示刷新率和请求帧率策略。

### [P1] 06　轨道采样在惯性撞边时中止

[`crates/engine/src/scene/compositor_track.rs` · L261-L269](../../crates/engine/src/scene/compositor_track.rs#L261-L269)

```rust
if self.prop.is_scroll()
    && (matches!(self.curve, MotionCurve::Friction { .. })
        && (value <= min || value >= max)
        || value < min - 0.5
        || value > max + 0.5)
{
    return None;
}
value = value.clamp(min, max);
```

[`crates/engine/src/tree/scroll/tick.rs` · L213-L221](../../crates/engine/src/tree/scroll/tick.rs#L213-L221)

```rust
if !snap && velocity.abs() >= 0.02 && super::program::axis_blocked(tree, id, prop, velocity) {
    if super::chain::handoff_fling(tree, id, prop, velocity) {
        note_scroll_phase(tree, id, crate::motion::ScrollPhase::Idle, 0.0, 0.0);
        return;
    }
    if super::program::bounce_fling(tree, id, prop, velocity) {
        note_scroll_phase(tree, id, crate::motion::ScrollPhase::Settling, 0.0, 0.0);
        return;
    }
```

越出列表安全窗口、穿过阈值和轨道完成也可能返回 `None`。[Raster](../../crates/engine/src/raster/submit.rs#L627-L634) 会退出本帧采样，[宿主](../../crates/engine/src/host/runtime/compositor_animation.rs#L295-L307) 将控制权交回 UI。新程序只接收当前轨道的样本，无法自行决定下一段物理运动。

**建议**　在同一趟行程标注稳定滑行、已启动回弹、撞边转回弹和跨列表窗口。前两者验证自主采样，后两者记录交接时延和位置连续性。若要求撞边期间不依赖 UI，还需设计分段运动、剩余速度、吸附及滚动链的所有权。

### [P1] 07　真实页面中的 Canvas 和全局时钟可能阻止接管

[`crates/javascript/src/session/player/vm/canvas.rs` · L1221-L1225](../../crates/javascript/src/session/player/vm/canvas.rs#L1221-L1225)

```rust
let defer_when_offscreen = match args.get(3) {
    None => true,
    Some(value) if value.is_undefined() || value.is_null() => true,
    value => optional_bool(value, "bindCanvas").map_err(|error| raise(ctx, &error))?,
};
```

[`crates/javascript/src/session/player/session.rs` · L651-L659](../../crates/javascript/src/session/player/session.rs#L651-L659)

```rust
if host.observes_frame() {
    return Err(CompositorBlockReason::GlobalFrameHook);
}
let tree = inner.tree.borrow();
if let Some(node) = canvas::compositor_observer(inner, &tree) {
    return Err(CompositorBlockReason::CanvasVisibilityObserver {
        node: node.to_raw(),
    });
}
```

[可见性检查](../../crates/javascript/src/session/player/vm/canvas.rs#L896-L908) 会扫描启用离屏延迟绘制的活动 Canvas。若它们处于运动子树中，滚动卡片上的静态封面也可能触发阻塞。全局逐帧驱动器、未停止的预览、待处理 UI 任务和滚动监听也会改变资格。

**建议**　已准备完毕的静态封面可预绘或按需指定 `deferWhenOffscreen={false}`，动态画面按可见性启停。保留真实业务刷新与安全检查。记录完整页面实际接管比例和阻塞原因。对滚动容器之外的联动目标，统一检查平台视图、几何观察、Canvas 可见性及窗口拖动区域。

### [P1] 08　错误定位可以精确到节点，当前调度只能按整帧回退

[`crates/engine/src/host/runtime/ui_frame.rs` · L844-L851](../../crates/engine/src/host/runtime/ui_frame.rs#L844-L851)

```rust
match session
    .compositor_eligibility(&tree.tracks)
    .and(topology_ok)
{
    Ok(()) if has_compositor_work => (Some(runtime.compositor.epoch), false),
    Ok(()) => (None, false),
    Err(reason) => {
        let prefetch_wait =
```

[`crates/engine/src/host/runtime/ui_frame.rs` · L860-L862](../../crates/engine/src/host/runtime/ui_frame.rs#L860-L862)

```rust
        (None, prefetch_wait)
    }
}
```

原方案以 `Result<Vec<CompositorScrollProgram>, ()>` 传递编译失败，既丢失节点信息，又可能把“无需程序”和“需要但无法编译”都表现为空数组。当前宿主对整个场景执行一次资格判断。一个不支持的绑定可能让其他独立轨道一并回到 UI。

**建议**　用包含源节点、可选轨道 ID 和具体阻塞原因的错误类型，录制与资格检查共用结果。保留已有 timeline 和 track 数据，失败时整帧回退到 Rust UI 求值。用两个同时活动的 Scroll 验证一个驱动圆角、另一个驱动透明度时不会漏更新。若坚持逐轨接管，必须扩展混合所有权设计。

### [P1] 09　仅检查图层写冲突会遗漏源槽竞争和间接依赖

[`crates/engine/src/tree/motion_graph.rs` · L407-L415](../../crates/engine/src/tree/motion_graph.rs#L407-L415)

```rust
tree.node(scroll_node)?;
if !tree.motion.graph_engine.graph.is_live(target) {
    return Err(Error::BadNumber);
}
let id = tree.motion.graph_engine.alloc_binding_id();
tree.motion
    .graph_engine
    .scroll_values
    .push(ScrollValueBinding {
```

[`crates/engine/src/tree/compositor_motion.rs` · L465-L471](../../crates/engine/src/tree/compositor_motion.rs#L465-L471)

```rust
ScrollTargetProp::ScrollX | ScrollTargetProp::ScrollY => {
    let channel = rule.prop.scroll_channel()?;
    if self.motion.scroll_target_blocked(target, channel) {
        return None;
    }
    let (_, limit) = super::scroll::scroll_channel_from(
        self.store,
```

当前实现验证节点存在和槽位存活。两个 Scroll 写同一 ValueId 时，UI 的绑定遍历顺序与只采样活跃轨道的 Raster 可能产生不同结果。另一个反例是 A 通过旧规则滚动 B，B 的 PaintY 再驱动标题。B 没有直接轨道，标题也没有图层写冲突，依赖仍会丢失。

**建议**　验证节点类型和可写源，明确重复绑定、手动写入与 timeline 竞争的行为。建议一个源槽同一时刻只有一个驱动者。把共享下游的滚动输入合并求值，不能解析的间接依赖安全回退。复用 [属性重叠规则](../../crates/engine/src/tree/motion_graph.rs#L688-L700)，同时覆盖 Scale 与 ScaleX/Y、旧规则写入、同一着色器槽及跨程序写入。

### [P1] 10　滚动子图的静态输入变化可能沿用旧快照

[`crates/engine/src/tree/motion_graph.rs` · L103-L111](../../crates/engine/src/tree/motion_graph.rs#L103-L111)

```rust
pub(super) fn affects_active_programs(&self, id: ValueId) -> bool {
    if self.timelines.is_empty() {
        return false;
    }
    let touched = self.graph.dependent_values(&[id]);
    if self.timelines.iter().any(|entry| {
        let driven = self.graph.dependent_values(&entry.timeline.targets);
        touched.iter().any(|val| driven.contains(val))
    }) {
```

[`crates/engine/src/tree/record/retained.rs` · L425-L429](../../crates/engine/src/tree/record/retained.rs#L425-L429)

```rust
pub(super) fn can_patch_retained_values(tree: &Tree) -> bool {
    !tree.scene.retained.invalid
        && !tree.motion.motions.tracks_stale()
        && !tree.motion.graph_engine.programs_stale
}
```

现有活跃程序判断只跟踪 timeline。设 `translateY = paintY × factor`，当 paintY 为零时更改 factor，当前像素不会变化，下一次采样却应使用新系数。单纯把目标放进 tracked_layers 无法涵盖这个例子。

**建议**　把滚动子图依赖纳入失效判断。新增绑定即使初值相同也需检查重录。覆盖解绑、节点回收、修改系数、源 offset 与回收列表项重新绑定。成对验证相关输入触发重编译，无关输入仍走局部补丁。

### [P1] 11　增量提交与列表换窗可能重置 DiffClamp 历史

[`crates/engine/src/raster/submit.rs` · L570-L576](../../crates/engine/src/raster/submit.rs#L570-L576)

```rust
frame.compositor_overrides.clear();
frame.shader_uniform_overrides.clear();
frame.program_runners = tree
    .programs
    .iter()
    .map(CompositorProgramRunner::new)
    .collect();
```

[`crates/engine/src/host/runtime/compositor_animation.rs` · L442-L452](../../crates/engine/src/host/runtime/compositor_animation.rs#L442-L452)

```rust
|| submission.tree.as_ref().is_none_or(|tree| {
    tree.tracks.len() != run.plan.tree.tracks.len()
        || tree.programs.len() != run.plan.tree.programs.len()
        || tree
            .tracks
            .iter()
            .any(|track| !run.plan.tree.tracks.iter().any(|old| old.id == track.id))
        || tree
            .programs
            .iter()
            .any(|prog| !run.plan.tree.programs.iter().any(|old| old.id == prog.id))
```

UI 准备新窗口期间，Raster 可能已多跑数帧。每次从新快照构造 runner 会丢失这段历史，尤其在饱和后反向滚动时。宿主当前核对的是 tracks 和 programs。换窗首帧也明确设置了[全屏重绘](../../crates/engine/src/raster/submit.rs#L601-L614)。

**建议**　定义稳定程序身份、依赖版本和兼容条件。兼容时按逻辑 ValueId 转移最新历史并重新映射图层，不兼容时明确交接。若不改宿主，应在现有资格检查和 Raster 安装边界证明兼容，否则拒绝热替换。提交只接受匹配当前世代、已呈现的样本，先同步几何和源基值，恢复 DiffClamp 历史后一次求值。区分稳定窗口局部重绘和换窗首帧。

### [P1] 12　手势释放速度和弹簧初速度单位不同

[`crates/engine/src/input/gesture.rs` · L242-L244](../../crates/engine/src/input/gesture.rs#L242-L244)

```rust
/// Recent positions for a weighted linear fit, in scene points per millisecond.
#[derive(Clone)]
pub struct VelocityRing {
```

[`crates/engine/src/tree/gesture/press.rs` · L424-L429](../../crates/engine/src/tree/gesture/press.rs#L424-L429)

```rust
            let _ = tree.arm_fling(id, speed.0, speed.1);
        }
        crate::tree::scroll::arm_chained_overscroll_spring(tree, id, speed.0, speed.1);
    }
    gestures.push(Gesture::DragEnd(id, speed.0, speed.1));
}
```

[`crates/engine/src/motion/timeline.rs` · L492-L500](../../crates/engine/src/motion/timeline.rs#L492-L500)

```rust
let (s_ms, spring) = *started.get_or_insert_with(|| {
    let x0 = from.unwrap_or_else(|| graph.get(*target).unwrap_or(0.0));
    let v0_per_sec = velocity.unwrap_or_else(|| graph.velocity(*target));
    (
        start_ms,
        Spring::from_params(
            x0, v0_per_sec, *to, *stiffness, *damping, *mass, *threshold,
        ),
    )
```

手势拟合单位为 pt/ms，经 [nodes.rs](../../crates/javascript/src/session/player/nodes.rs#L185-L188) 和 [turns.rs](../../crates/javascript/src/session/player/vm/turns.rs#L254-L265) 原样传入 JS。弹簧接收每秒速度。用 MotionValue.set 跟手还会[清零源速度](../../crates/engine/src/motion/graph.rs#L425-L429)。

**建议**　统一在交互适配层换算。Push 的 350 pt/s 对应原始 0.35 pt/ms。卡片弹簧显式传入 `vx * 1000`，归一化进度再除以有效行程并处理方向。测试相同 25% 位移的慢放取消与快甩提交、系统取消，以及旧卡未落定时的新触摸。

### [P1] 13　场景起止和帧率均值不能证明阻塞期间画面仍在变化

[`examples/bench/jank/jank.py` · L171-L175](../../examples/bench/jank/jank.py#L171-L175)

```python
if m := MARK_RE.search(raw):
    now_ms = time.time() * 1000.0
    if scenario is not None and window_start_ms is not None:
        windows.append((scenario, window_start_ms, now_ms))
    name = m["name"]
```

[`crates/engine/src/host/runtime/compositor_animation.rs` · L583-L591](../../crates/engine/src/host/runtime/compositor_animation.rs#L583-L591)

```rust
vsync_ns: Some(posted_ns),
target_present_ns: target_present_ns(posted_ns, time),
ui_start_ns: posted_ns,
ui_done_ns: posted_ns,
raster_start_ns: mono_ns_at(raster_started),
topology: Some(self.topology),
budget_ns: ms_to_ns(time.interval_ms),
compositor_only: true,
..ScheduleTiming::default()
```

现有 [JSONL 输出](../../crates/engine/src/host/timing.rs#L295-L320) 提供工作耗时、呈现调用完成时间和间隔，未包含探针、滚动程序身份及输出变化。120 Hz 下一次漏刷新可能只产生约 16.7 ms 间隔，低于原案的 50 ms 长帧线。重复提交静止画面也能产生良好的帧率。

**建议**　在同一单调时钟上关联动作、探针、所有权、轨道、采样输出和实际提交记录。覆盖探针两端跨界间隔。探针落在动画结束后或缺失采样时不得给出隔离通过结论。明确当前 present_done 观测的是宿主呈现调用完成，物理屏幕显示还需要平台显示反馈。

### [P2] 14　泄漏验证需要活跃对象计数和一致的检查点

[`crates/javascript/src/session/player/mod.rs` · L312-L320](../../crates/javascript/src/session/player/mod.rs#L312-L320)

```rust
#[cfg(test)]
pub(crate) fn test_motion_counts(&self) -> (usize, usize, usize) {
    let tree = self.inner.tree.borrow();
    (
        tree.live_motion_value_count(),
        tree.active_timeline_count(),
        self.vm.host.pending_timeline_resolvers(),
    )
}
```

[无头测试的 trace](../../crates/cli/src/testing/test.d.ts#L21-L33) 目前有创建量和更新量，缺少活跃 MotionValue 等计数。完整应用常驻播放器和外壳也可能合法持有运动值。

**建议**　TS 验证业务行为，Rust 在同一 VM 内重复执行挂载、打断和卸载，记录活跃节点、运动值、滚动绑定、timeline、resolver 与定时器。退出页面后比较该页拥有的资源，回到总览后比较同状态的多轮计数，销毁 VM 后检查最终释放。RSS 上升需结合缓存上限和对象存活趋势判断。

### [P2] 15　新旧入口与运行环境需要同步迁移

[`crates/javascript/tests/session_bench.rs` · L160-L163](../../crates/javascript/tests/session_bench.rs#L160-L163)

```rust
fn bench_components() {
    let grid_code = bundle_bench("src/grid.tsx");
    let mut grid_mount = Vec::with_capacity(9);
    let mut grid_update = Vec::with_capacity(15);
```

[`examples/bench/jank/jank.py` · L70-L74](../../examples/bench/jank/jank.py#L70-L74)

```python
for profile in ("release", "debug"):
    candidate = REPO / "target" / profile / name
    if candidate.is_file():
        return candidate
raise SystemExit(f"could not find target/release/{name} or target/debug/{name}")
```

当前 Rust 测试从工作树读取 TSX，删除旧文件会影响历史二进制。现有 Python 自动查找 Release 再回退 Debug，可能把不同构建写入同一平台基线。当前 [justfile](../../justfile#L116-L138) 已有 bench-test、bench-rust、bench-jank 和 motion-lab，尚无独立的 just bench。

**建议**　先固定可复现的同负载 A/B 输入，再同步迁移调用方、文档与入口。正式测量明确选择并校验 Release 宿主与 bundle，记录二进制来源。跨版本比较使用相同剧本与数据，不能把旧玩具负载和新真实应用之间的差值解释为引擎回归。

<a id="design"></a>

## 4. 建议采用的落地结构

### 4.1 App、驱动器和测量器的职责

```mermaid
flowchart TD
    PS["jank.py 启动与校验完整运行"] --> HOST["同一 macOS 宿主和窗口"]
    HOST --> APP["main.tsx 一次挂载 BenchApp"]
    APP --> NAV["应用外壳、路由、共享状态与总览"]
    NAV --> PAGES["12 个业务页面及正常转场"]
    JOURNEY["统一旅程、输入轨迹和后置断言"] --> DRIVER["实机输入适配器"]
    DRIVER --> HOST
    JOURNEY --> HEADLESS["无头适配器验证同一业务路径"]
    PAGES --> ENGINE["引擎布局、手势、MotionGraph 与 Raster"]
    HOST --> LOG["同一时间线"]
    ENGINE --> LOG
    LOG --> REPORT["完整性检查、全局判定和最差帧诊断"]
```

| 位置 | 建议职责 |
|---|---|
| `examples/bench/src/main.tsx` | 唯一 App 启动入口。手动和正式自动模式共用构建产物 |
| `src/ios/app.tsx`、`navigation.ts`、`store.ts` | 管理路由、返回栈、滚动锚点、共享收藏、邮件、关注、播放和设置 |
| `src/ios/registry.ts`、`phone-frame.tsx`、`scenes/*` | 维持展示顺序、语义定位、页面组件与 MiniPreview。移除页面独立预算 |
| `src/ios/theme.ts`、`widgets.tsx` | 固定种子、业务数据、排版、头像、插画、图表、玻璃及主题。避免玻璃嵌套 |
| `tests/ios-layouts.test.tsx` 和共享旅程描述 | 同一完整路径的无头行为测试。断言页面间数据关系和资源回收 |
| `jank/jank.py` 和输入适配器 | 组织完整重复、实机回放、收集时间线、校验和写入全局结果 |
| `crates/javascript/tests/session_bench.rs` | 测量应用挂载、会话输入和 UI 帧成本，保留必要的 FFI 工程对照 |
| `crates/engine/src/raster` 测试 | 验证离线程采样、输出、状态转移和脏区，避免将 JsSession.frame 耗时误报为 GPU 时间 |

**删除范围**　移除旧 buttons、grid、rows、positional、positional-view、ts-button、jank-view、旧 bench.test 和旧基线。旧 jank.tsx 与 jank-stall.ts 的职责迁入统一启动配置或驱动层，不新增独立页面 entries。保留 motion-lab.tsx、stall.tsx、motion-lab.test.tsx 和 README 的 `#motion-lab` 锚点。添加 `@impasto/glisse` 后通过 `impasto sync` 生成工程文件。

**Rust 基准迁移**　应用相关的 Rust 测试从同一入口启动。需要某个业务状态时先经正常导航到达，保留实际状态，再在指定动作前后采集底层计数。专项结果明确注明覆盖范围。

| 原案中的函数 | 建议安排 |
|---|---|
| `bench_components`、`bench_cold_start_bytecode` | 测完整应用首次挂载、首帧及首次可操作，分别记录源码加载与字节码加载条件 |
| `bench_list_scroll`、`bench_list_scroll_8px` | 保留 FFI 对照所需的步长和缓存条件。由 App 内的收件箱提供一致负载，记录实际滚动与回收次数 |
| `bench_dom_counts` | 在整趟旅程记录 DOM 与节点统计，另跑带计数器的版本，不把计数耗时混入正式计时 |
| `bench_positional_mount` | 两个分支均用内联夹具，保留样式引擎覆盖，不进入应用入口 |
| 拟新增的滚动图与叠卡微测 | 把真实操作放进统一旅程。需要微测时在 Engine、Raster 或 Runtime JS 层复用对应事件轨迹，注明测量边界 |

### 4.2 建议的接口边界

页面只负责业务行为和显示。由同一套旅程描述决定输入顺序和断言。建议用下面的形状替换原案中分散在 12 个组件里的 autoDrive、cycleMs 和 onCycleComplete。

```ts
type BenchStressLevel = "standard" | "heavy";

interface RunConfig {
  stress: BenchStressLevel;
  seed: number;
  minDurationMs: number;
  startupStallMs: number;
  stallProbeMs: number;
}

interface PointerSample {
  elapsedMs: number;
  xPt: number;
  yPt: number;
  phase: "down" | "move" | "up" | "cancel";
}

type UserInput =
  | { kind: "tap" }
  | { kind: "text"; text: string }
  | { kind: "wheel"; dxPt: number; dyPt: number }
  | { kind: "drag"; samples: readonly PointerSample[] };

interface InputScriptStep {
  id: string;
  target: string;
  input: UserInput;
  readyWhen: string;
  expect: string;
  timeoutMs: number;
}
```

`target` 用稳定的语义标识定位，动作开始前读取实际可见矩形并映射坐标。readyWhen 与 expect 指向具名断言，未知断言直接失败。等待条件只放在动作边界，连续拖动按时间戳发送，不等每帧完成才发送下一个移动。记录计划和实际输入时间，防止驱动器跟着慢帧降速。系统级鼠标键盘回放、宿主事件注入和无头事件模拟分别注明覆盖的输入层级。正式基准固定一种经过验证的实机输入路径。

原案的 3,200 ms 可以保留为手动预览节奏。正式旅程根据动作完成和业务结果推进。超时应指出最后一个动作、预期结果和实际状态，不得跳到下一页继续计为成功。

### 4.3 引擎和 FFI 的保留项

1. **六个滚动通道**　保留 OffsetX/Y、OverscrollX/Y、PaintX/Y。Paint 直接读取钳位偏移加实际橡皮筋位移。保留已有 ScrollSource 在离散阈值上的单通道语义。将 `{axis: "y", includeOverscroll: true}` 规范化为 PaintY。明确显式通道与布尔选项组合的行为，记录现有 [horizontal / vertical 别名](../../crates/javascript/src/session/player/vm/dom/motion.rs#L546-L552) 的兼容策略。
2. **编译与采样**　保留 ScrollProgramInput、CompositorScrollProgram、Runner 和 Snapshot 扩展。每个输入解析到唯一有效的驱动轨道，只有互补分量静止时使用 paint_base。多输入先全部写入再求值。源槽不存在、样本错配或非有限值时不得提交半帧结果。相同数值写入返回未变化，不能直接解释成错误。
3. **覆盖与提交**　复用现有变换、透明度和 uniform 写入逻辑，保留同层不同属性和 pivot。把源基值与附加 offset 区分开，避免交接时重复相加。验证时在浮点图输出比较误差，量化后的 8 位透明度按对应精度比较。测试上下边界、跨零、打断、旧样本、换窗、DiffClamp 饱和反向和提前释放。
4. **真实接入点**　当前 Raster 使用 [Frame](../../crates/engine/src/raster/mod.rs#L243) 以及 [submit_scene](../../crates/engine/src/raster/submit.rs#L323)、[submit_layer_delta](../../crates/engine/src/raster/submit.rs#L505)。[bindScroll](../../crates/javascript/src/session/player/vm/dom/motion.js#L225-L240) 已有幂等清理，扩展参数时保留。同步更新声明和技能参考文档。
5. **FFI 证明**　按 [AGENTS.md](../../AGENTS.md) 验证异常传播、参数 getter 重入、GC 与终结器、跨上下文隔离、VM 销毁重建、线程交接、关闭清理和提前返回。性能采用同机、同工具链、同负载的 Release 交错对照。分开运行分配、value/atom dup 和 free 计数。复用 bench_calls、bench_list_scroll、bench_gc_animation，补充绑定创建、重复更新、释放。结果在噪声内时优先保留所有权清晰的简单实现。

<a id="metrics"></a>

## 5. 全局测量、诊断和门禁

### 5.1 建议命令

以下是重构后的目标接口。所有正式命令覆盖同一完整业务路径。

```sh
just bench
just bench-jank
just bench-jank --stress heavy
just bench-jank --runs 1 --duration 600
just bench-jank --stall-probe 80
just bench-jank --runs 3 --write
just bench-jank --json report.json
```

`just bench` 用于交互体验。`just bench-jank` 建议默认执行三次独立全量运行。`--duration` 单位为秒，作用于每次运行。`--stall-probe` 单位为毫秒，在同一旅程的指定滚动动作中触发。`--stall` 可保留为启动退化的负向校验。注入了异常负载的数据不能覆盖正常基线。保留宿主、窗口、种子、日志及输出配置，去掉只跑某页的正式选项。看门狗按完整动作超时、启动与收尾余量、长跑目标计算。

### 5.2 事件与帧的关联

下列事件示例只表达协议，不含测量结果。由驱动器和宿主在事件发生时写入同一单调时基，另附 run_id、journey_id、序号和时间戳。宿主在 JS 同步阻塞期间独立采集帧，避免逐帧打印 JS 日志扰动测量。

```text
@@jank run-start
@@jank journey-start
@@jank page list
@@jank action-start open-attachment
@@jank page grid
@@jank action-ok open-attachment
…
@@jank action-start album-pull-release
@@jank probe-start album-pull-release
@@jank probe-end album-pull-release
@@jank action-ok album-pull-release
…
@@jank checkpoint overview-return
@@jank journey-end
@@jank done
```

页面标记允许重复和重叠。用全局帧 ID 去重并给转场附加源页和目标页。最后一个动作完成后等待对应画面提交、清理检查点和采集器刷盘，再确认结束。读不到事件、时钟无法对齐或样本不完整时应输出缺失原因。

### 5.3 一份结果应回答的五个问题

| 问题 | 全局指标与计算口径 | 证据边界 |
|---|---|---|
| 工作做完了吗 | 完整旅程数、计划与成功动作数、业务断言、实际输入数、页面与回访覆盖 | 任何一次少跑必需动作都使整组无效 |
| 用户等了多久 | 启动到首次提交、首次可交互、输入到首个相关视觉更新的 p50/p95/p99、旅程总耗时 | 需要输入与目标更新的因果标识。无法关联时明确记为未测 |
| 运动是否连续 | 活跃区间呈现间隔 p50/p95/p99/max、超预算比例、最大连续漏刷新数、最差间隔的动作上下文 | 真实静止单列，按动作语义标定。预期运动中没有帧属于停顿，禁止自动归为静止 |
| 成本在哪里 | UI、Raster、编码耗时分布、布局和文本次数、局部重绘比例、合成器接管占比与回退原因 | 当前 [work_ms](../../crates/engine/src/host/timing.rs#L458-L469) 在拆分流水线时取 UI 和 Raster 的较大值。编码耗时不能直接当 GPU 执行时间 |
| 跑久后是否稳定 | 进程内存峰值、相同回访点的增长趋势、GC 停顿、存活节点与绑定、未完成任务数 | 部分指标需新增观测能力。记录采样来源和缺失值，禁止以零代替未测 |

**计算原则**　每次运行从原始帧独立计算整体分位数，跨次报告中位数、范围和最差一次。禁止平均页面 p99 或合并多次样本掩盖失败。全局结果同时保留最差动作时间线，确保短促异常不会被长时间流畅动画稀释。固定预算下的工作耗时超标率与实际显示周期下的 over_pct 分列。8.33 ms 是 120 Hz 对应的参考周期，60 Hz 设备无法出具 120 Hz 结论。

**探针判定**　在滚动已释放、目标输出仍应变化的时段注入同步阻塞，保留探针开始前最后一帧和结束后第一帧。记录实测阻塞时长、有效刷新周期、程序身份、输出变化、合成器状态、帧间隔和交接原因。80 ms 在 120 Hz 下约跨 9.6 个周期，具体期望次数按实际边界对齐。缺少接管证据、页面未运动或只有重复静帧时不能判定隔离成功。若默认宿主发生停顿，如实计入全程结果。

### 5.4 诊断示例

假设一次收藏操作引发的布局更新恰好撞上返回转场。旧做法分别测量网格和收件箱，可能两者都很快。新报告应能沿同一个运行 ID 追踪以下事件链。

```text
批量收藏输入
  → 媒体库更新 → 邮件附件徽章变更
  → 用户侧滑返回 → 两页同时参与转场
  → 关联帧的 UI、Raster、呈现间隔及回退原因
  → 回到原邮件 → 锚点与收藏状态校验
```

这段操作只对整体帧分布贡献一次。报告中的最差帧可同时关联来源页、目标页和触发动作。即使全程 p99 未明显变化，单次严重长帧或返回状态错误仍然会触发全局规则。该例用于说明诊断方法，没有预设性能瓶颈。

### 5.5 全局判定与基线保护

1. **先验完整性**　逐次验证所有必需动作、后置条件、最终回访、采样与结束标记。崩溃、超时、脚本异常、输入丢失和度量缺失均列出原因。任何必要证据缺失时返回无效并使命令失败。
2. **再验体验**　对每次完整运行同时检查全局尾部耗时、最差活跃间隔、持续漏帧、输入响应和资源净增长。50 ms 可作为严重长帧告警，不能单独证明流畅。首次采集前明确绝对门槛与适用硬件，回归容差依据相同工作负载的重复波动确定。尚未标定时输出观测值与待标定状态。
3. **最后比较基线**　同一工作负载版本、设备、OS、构建、线程配置、实测刷新档位、视口、倍率、输入方式、种子、压力与探针配置才可直接比较。将提交哈希作为溯源字段，不作为禁止跨提交比较的键。一份综合基线按运行配置保存，页面明细仅作诊断。
4. **返回一个结论**　完整且符合门槛才通过。性能越界报告失败，缺证据报告无效，环境不匹配报告不可比较。正常、Heavy、长跑与探针各自覆盖全 App，不能互相覆盖基线。性能比较保留原始数据和最差帧，不将多种指标压成缺乏解释的总分。

<a id="delivery"></a>

## 6. 实施顺序与完成条件

| 步骤 | 工作内容 | 退出条件 |
|---|---|---|
| 1 | 定义完整旅程、语义目标、动作结果、线程与时钟记录，锁定同负载对照方式 | 故意跳过动作、截断日志、错配构建时门禁可识别无效运行 |
| 2 | 建立统一 App 外壳、共享状态、导航与回访，接通实机和无头输入 | 从邮件进相册再返回，能证明同一实例、同一业务对象与正确位置 |
| 3 | 接入六通道和离线程程序，先在应用内完成专辑页和横向轮播 | 正负 Paint、尾部回弹、换窗、反向、打断、冲突回退和历史提交符合 UI 对照 |
| 4 | 在同一应用内补齐其余页面、跨页业务路径、主题、Heavy 和长跑 | 所有必需交互和回访断言通过，无遗留后台绘制或无界资源增长 |
| 5 | 同步迁移 Rust 调用方、文档、脚本和旧入口，保留独立 Motion Lab | 旧入口无引用，工具链能打包、分析、测试，旧基准不再进入应用报告 |
| 6 | 发布构建完整重复、全量 Heavy、长跑、探针及负向校验 | 归档原始帧、动作与环境，生成可复现的全局基线和回归结论 |

步骤 2–3 的中间验证只用于发现设计问题，不能发布为 App 基准成绩。完整实现后执行 `just bench-test`、`just bench-rust`、`just check` 和全量实机命令。若另案改变 vsync 所有权或协议，还应运行 `just vsync-check` 并重新核对相关模型。

<a id="checks"></a>

## 7. 本次实际核验

下表是当前代码的检查结果。过滤器可能覆盖相同测试，数量不可直接相加。原方案将两个位置过滤器写在同一条 cargo test 命令中，当前 Cargo 会拒绝第二个过滤器，以下已拆开执行。

| 命令 | 结果 |
|---|---|
| `cargo test --locked -p impasto-engine --lib motion_graph` | 2 项通过 |
| `cargo test --locked -p impasto-engine --lib compositor` | 17 项通过 |
| `cargo test --locked -p impasto-raster --lib compositor_program` | 2 项通过 |
| `cargo test --locked -p impasto-runtime-js --lib motion_` | 13 项通过 |
| `just check` | 复跑通过，输出 `check ok`。包含格式、声明、边界、Clippy、Rust 与 TypeScript 测试、标准契约和类型检查 |

首次检查遇到 [native.rs 第 448 行](../../crates/embedder/src/macos/native.rs#L448) 的 `clippy::unnecessary_box_pin`。随后工作区出现独立的 `std::pin::pin!` 修改，完整检查在该工作区状态下通过。该修改不属于本次审查。

本次交付范围为规划审查。未修改应用、引擎、宿主和生成文件，未执行尚未实现的新全量旅程，也未生成新的 Metal 性能基线。
