#version 450
// The vertex colour times the font atlas (white where there is no glyph). The colours are
// already what the screen shows (the swapchain is UNORM): nothing to encode.

layout(set = 0, binding = 0) uniform sampler2D atlas;

layout(location = 0) in vec4 v_color;
layout(location = 1) in vec2 v_uv;

layout(location = 0) out vec4 color;

void main() {
    color = v_color * texture(atlas, v_uv);
}
