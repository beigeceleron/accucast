#version 450
// The menu's triangles (Dear ImGui's vertices): positions in window points, mapped onto the
// whole swapchain image by `scale` and `offset`.

layout(push_constant) uniform Map {
    vec2 scale;
    vec2 offset;
} map;

layout(location = 0) in vec2 pos;
layout(location = 1) in vec2 uv;
layout(location = 2) in vec4 color;

layout(location = 0) out vec4 v_color;
layout(location = 1) out vec2 v_uv;

void main() {
    v_color = color;
    v_uv = uv;
    gl_Position = vec4(pos * map.scale + map.offset, 0.0, 1.0);
}
