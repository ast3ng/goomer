# goomer

一个用 Rust 编写的轻量级 **Wayland + GNOME** 屏幕放大工具，灵感来自 [tsoding/boomer](https://github.com/tsoding/boomer)。

`goomer` 捕获当前屏幕画面后，通过原生 Wayland 窗口与 EGL/OpenGL 着色器实现丝滑的惯性缩放、拖拽平移、手电筒聚光灯以及实时像素网格观察，专为 GNOME Wayland（同样兼容常见 wlroots 合成器）优化。

## 特性

- **原生 GNOME Wayland 支持**：通过 D-Bus 调用 `org.freedesktop.portal.Screenshot`（XDG Desktop Portal）获取屏幕截图，无需 XWayland；同时保留 `org.gnome.Shell.Screenshot`、`grim`（wlroots）以及 `--image <PATH>` 本地图片加载支持。
- **GPU 加速渲染**：基于 `khronos-egl` + `wayland-egl` + OpenGL 3.3 Core（自动回退到 OpenGL ES 3.0），`eglSwapInterval(0)` 搭配 `wl_surface.frame()` 帧同步，静止时 0% CPU 占用。
- **HiDPI 与分数缩放**：支持 `wp_viewporter` + `wp_fractional_scale_v1`，在 125%、150%、200% 等缩放比例下保持清晰锐利。
- **boomer 风格物理手感和快捷键**：以鼠标光标为中心的指数缩放、惯性拖拽、水平镜像、手电筒渐显/半径调节。
- **动态过滤切换**：放大倍数 ≥ 2× 时自动切换为邻近像素过滤（`GL_NEAREST`）方便查看像素细节，也可按 `n` 键手动切换自动/邻近/线性过滤。
- **自定义片段着色器与热重载**：支持 `--shader` 传入自定义 GLSL 着色器，并可通过 `Ctrl + R` 实时热重载。
- **单实例 Toggle 切换与常驻 `--daemon`**：默认启用单实例互斥（通过 `$XDG_RUNTIME_DIR/goomer.sock`），再次按下绑定的全局快捷键会直接关闭正在运行的 `goomer`；启用 `--daemon` 后台预热模式后，Wayland/EGL 上下文与 D-Bus 会话常驻内存，快捷键几乎零延迟瞬时弹出与收回。
- **可辨识的状态指示与瞬时冻结遮罩**：进入放大模式后自动切换提示光标（默认放大镜 `zoom-in`，可配 `grab` / `crosshair` / `default`）并在视口边缘渲染高亮边框与入场脉冲；配合扩展 v3，按下快捷键后 ~5ms 内先用 GPU 纹理冻结屏幕并拦截鼠标点击，彻底杜绝延迟期间误拖动底层窗口。
- **可配置截图闪烁与窗口动画**：支持通过配置文件或命令行开关控制是否播放截图白屏闪烁与窗口弹出/全屏/关闭动画（配合扩展 v3）。
- **低延迟并行初始化**：Wayland 全局对象发现、EGL 上下文与着色器编译与后台截屏并行执行，并支持 `GRW0` 原始像素直传加载。

## 构建与安装

### 系统依赖

需要安装 Rust 工具链以及 Wayland、EGL、OpenGL 开发库：

- **Fedora**：
  ```bash
  sudo dnf install rust cargo wayland-devel mesa-libEGL-devel mesa-libGL-devel dbus-devel
  ```
- **Ubuntu / Debian**：
  ```bash
  sudo apt install rustc cargo libwayland-dev libegl-dev libgl-dev libdbus-1-dev pkg-config
  ```
- **Arch Linux**：
  ```bash
  sudo pacman -S rust wayland libglvnd dbus
  ```

### 编译安装

```bash
cargo build --release
cargo install --path .
```

## 快捷键与鼠标操作

| 操作 / 按键 | 说明 |
| :--- | :--- |
| **滚轮 / `=` / `-` / 小键盘 `+` `-`** | 以鼠标光标为中心平滑放大 / 缩小 |
| **鼠标左键拖拽** | 平移画面（松开后带惯性滑动） |
| **方向键 (`↑` `↓` `←` `→`)** | 键盘微调平移 |
| **鼠标中键 / `0`** | 重置缩放、位置、镜像与手电筒默认半径 |
| **`f`** | 开关手电筒（聚光灯）模式 |
| **`Ctrl + 滚轮` / `Ctrl + +/-`** | 平滑调整手电筒聚光灯半径 |
| **`m`** | 水平镜像翻转画面 |
| **`n`** | 循环切换纹理过滤模式（自动 → 邻近像素 → 线性平滑） |
| **`r`** | 重新加载配置文件 |
| **`Ctrl + r`** | 热重载自定义片段着色器 |
| **`q` / `Esc` / 再次按下启动快捷键** | 退出程序 |

## 命令行参数

```text
goomer [OPTIONS]
```

- `-c, --config <PATH>`：指定配置文件路径（默认 `~/.config/goomer/config`）
- `--new-config`：生成默认配置文件并退出
- `-i, --interactive`：通过 Portal 打开 GNOME 交互式截图选择器
- `--backend <auto|gnome-extension|portal|gnome-shell|grim>`：指定截图后端（默认 `auto`，优先尝试 `gnome-extension`，不可用时自动回退到 `portal` / `grim`）
- `--image <PATH>`：直接加载本地图片文件（PNG/JPEG/BMP/PPM）而不截屏
- `--shader <PATH>`：加载自定义 GLSL 片段着色器（示例见 [examples/grayscale.frag](examples/grayscale.frag)）
- `--delay <MS>`：截图前延迟毫秒数（例如打开菜单后再截取）
- `--output <NAME>`：全屏时优先使用指定的 Wayland 显示器名称（如 `DP-1`、`eDP-1`）
- `--windowed`：以普通窗口模式打开而非全屏
- `--flash` / `--no-flash`：开启或关闭截图时的白屏闪烁效果（覆盖配置文件中的 `capture_flash`）
- `--window-animation` / `--no-window-animation`：开启或关闭窗口打开/全屏/关闭时的 GNOME 过渡动画（覆盖配置文件中的 `window_animation`）
- `--border` / `--no-border`：开启或关闭截图视口状态边框（覆盖配置文件中的 `border`）
- `--daemon`：以预热后台守护模式运行，监听 `$XDG_RUNTIME_DIR/goomer.sock`，每次运行 `goomer` 即可瞬时弹出/收回放大器
- `--quit-daemon`：通知正在运行的 `goomer --daemon` 干净退出
- `--allow-multiple`：允许同时启动多个 `goomer` 实例（默认再次运行会关闭已打开的实例）
- `--keep-screenshot`：保留 Portal/GNOME 返回的临时截图文件
- `-v, --verbose`：输出详细调试日志到 stderr

## 配置文件

运行以下命令生成默认配置文件：

```bash
goomer --new-config
```

默认配置路径为 `$XDG_CONFIG_HOME/goomer/config`（通常为 `~/.config/goomer/config`），采用与 `boomer` 兼容的 `key = value` 格式：

```ini
min_scale = 0.5
max_scale = 64.0
scroll_speed = 1.5
drag_friction = 6.0
scale_friction = 6.0
flashlight_radius = 200.0
flashlight_shadow = 0.8
flashlight_softness = 0.15
pixelated_zoom = true
capture_flash = false
window_animation = false
cursor_shape = zoom-in
border = true
border_width = 3.0
border_color = #63b3ed
border_alpha = 0.75
border_pulse = true
```

新增状态指示配置说明：
- `cursor_shape`：进入截图后的空闲光标样式，支持 `zoom-in`（放大镜）、`grab`（抓手）、`crosshair`（十字准星）、`default`（系统默认箭头）。
- `border` / `border_width` / `border_color` / `border_alpha`：在视口四周绘制极细状态边框，一眼区分当前处于截图内还是真实桌面。
- `border_pulse`：进入截图首帧播放 250ms 边缘高亮脉冲，确认画面已冻结且可交互。

## 消除截图闪屏、瞬时冻结遮罩与全屏动画（GNOME 配套扩展 v3）

GNOME Wayland 默认在 XDG Portal 截屏时会强制闪烁白屏，并在新全屏窗口打开/关闭时播放桌面过渡动画。仓库内置了一个极简配套 GNOME Shell 扩展（[gnome-extension/goomer@goomer](gnome-extension/goomer@goomer)），在 **v3** 中提供：

1. **瞬时 GPU 冻结遮罩与防误触隔离**：通过 `Shell.Screenshot.screenshot_stage_to_content()` 在数毫秒内直接获取 GPU 纹理并覆盖当前显示器，同时同步显示提示光标与状态边框、拦截鼠标点击/拖拽，彻底防止快捷键刚按下时误移动或误点击底层窗口；待 `goomer` 首帧渲染完成后自动无缝撤除。
2. **可控的截图闪屏**：默认静默抓屏（可通过 `capture_flash = true` 或 `--flash` 按需开启闪烁，且不阻塞窗口显示）；
3. **可控的窗口动画**：仅针对 `goomer` 窗口按配置跳过或保留入场、全屏切换与关闭动画（可通过 `window_animation = true` 或 `--window-animation` 按需开启），不影响其他应用；
4. **多显示器优化**：在多屏环境下仅截取当前所在显示器，缩短抓屏与编码耗时。

### 安装与升级

```bash
./scripts/install-gnome-extension.sh
```

> **提示**：Wayland 下的 GNOME Shell 无法热加载新安装或升级后的扩展 JS 模块。初次安装或升级到 v3 后，请**注销当前桌面会话并重新登录一次**，然后确认已启用：
> ```bash
> gnome-extensions enable goomer@goomer
> ```

启用后直接运行 `goomer`（默认 `--backend auto`）即可自动走扩展后端；若扩展未安装或未启用，会自动回退到 XDG Desktop Portal。

如需卸载扩展：

```bash
./scripts/install-gnome-extension.sh --uninstall
```

## 后台常驻模式（`--daemon` 推荐）

如果希望按下快捷键时完全跳过冷启动进程、Wayland 连接和 EGL 上下文初始化，可以在桌面会话中常驻运行 `goomer --daemon`：

- 现有全局快捷键命令**保持 `goomer` 不变**（无需修改 GNOME 快捷键）；
- 首次运行 `goomer` 会通知后台守护进程立即抓屏并贴图弹出，再次运行 `goomer`（或按 `q` / `Esc`）会立即销毁窗口并回到 0% CPU 休眠待命；
- 守护进程每次唤起前会自动重新读取配置文件，修改配置无需重启守护进程；如需退出守护进程，可执行 `goomer --quit-daemon`。

仓库提供了 systemd 用户服务模板 [scripts/goomer.service](scripts/goomer.service)，可直接安装并开机自启：

```bash
mkdir -p ~/.config/systemd/user
cp scripts/goomer.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now goomer.service
```

## GNOME Wayland 使用提示

### 1. 绑定全局快捷键（推荐）

在 **GNOME 设置 → 键盘 → 键盘快捷键 → 自定义快捷键** 中新增一条快捷键：

- **名称**：`goomer 屏幕放大`
- **命令**：`goomer`（如未将 `~/.cargo/bin` 加入桌面环境 `PATH`，请填写完整路径如 `/home/<用户名>/.cargo/bin/goomer`）
- **快捷键**：例如 `Super + Z`

### 2. 截图权限弹窗与 PermissionStore 重置

现代 GNOME Wayland 出于安全限制，非沙盒/外部程序初次请求静默截图（`interactive = false`）时，XDG Desktop Portal 可能会拒绝请求或记录拒绝状态。

- 如果遇到权限被拒绝的提示，可以临时使用 `goomer -i`（调用 GNOME 原生交互式截图确认）；
- 若此前误点了拒绝或希望清除权限缓存，可执行以下命令重置 GNOME Screenshot PermissionStore：
  ```bash
  dbus-send --session --print-reply=literal \
    --dest=org.freedesktop.impl.portal.PermissionStore \
    /org/freedesktop/impl/portal/PermissionStore \
    org.freedesktop.impl.portal.PermissionStore.DeletePermission \
    string:'screenshot' string:'screenshot' string:''
  ```

## 自定义片段着色器

`goomer` 会向片段着色器传入以下 Uniform 变量，可参考 [examples/grayscale.frag](examples/grayscale.frag) 编写自定义视觉效果：

- `u_tex` (`sampler2D`)：屏幕纹理
- `u_resolution` (`vec2`)：窗口物理像素分辨率
- `u_image_size` (`vec2`)：截图纹理尺寸
- `u_camera_pos` (`vec2`)：相机偏移（图像像素）
- `u_camera_scale` (`float`)：当前有效缩放倍数
- `u_mirror` (`float`)：`1.0` 或 `-1.0`
- `u_mouse` (`vec2`)：鼠标物理像素坐标（左上角为原点）
- `u_fl_shadow` (`float`)：当前手电筒阴影强度
- `u_fl_radius` (`float`)：当前手电筒物理像素半径
- `u_fl_softness` (`float`)：边缘柔和度
- `u_time` (`float`)：运行时间（秒）
- `u_border_width` (`float`)：状态边框物理像素宽度
- `u_border_color` (`vec4`)：状态边框 RGBA 颜色
- `u_border_pulse` (`float`)：入场脉冲强度（`1.0 -> 0.0`）
