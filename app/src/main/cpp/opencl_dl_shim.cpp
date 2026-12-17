// Thin static dlopen shim for Android OpenCL (used only when SILICA_WITH_OPENCL=ON).
// Avoids bundling a conflicting libOpenCL.so inside APK nativeLibraryDir while
// resolving Qualcomm Adreno /system/vendor/lib64/libOpenCL.so via <uses-native-library>.

#ifndef CL_TARGET_OPENCL_VERSION
#define CL_TARGET_OPENCL_VERSION 300
#endif

#include <CL/cl.h>
#include <CL/cl_ext.h>
#ifndef CL_PLATFORM_NOT_FOUND_KHR
#define CL_PLATFORM_NOT_FOUND_KHR (-1001)
#endif
#include <dlfcn.h>
#include <pthread.h>

namespace {

pthread_once_t g_opencl_once = PTHREAD_ONCE_INIT;
void* g_opencl_handle = nullptr;

void open_vendor_opencl_library() {
    static const char* kCandidates[] = {
        "/vendor/lib64/libOpenCL.so",
        "/system/vendor/lib64/libOpenCL.so",
        "libOpenCL.so",
    };
    for (const char* path : kCandidates) {
        void* h = ::dlopen(path, RTLD_LAZY | RTLD_LOCAL);
        if (h != nullptr) {
            g_opencl_handle = h;
            return;
        }
    }
}

void* resolve_symbol(const char* name) {
    ::pthread_once(&g_opencl_once, open_vendor_opencl_library);
    if (g_opencl_handle == nullptr) {
        return nullptr;
    }
    return ::dlsym(g_opencl_handle, name);
}

template <typename FnPtr>
FnPtr resolve_cl(const char* name) {
    return reinterpret_cast<FnPtr>(resolve_symbol(name));
}

} // namespace

extern "C" {

cl_int clGetPlatformIDs(cl_uint num_entries, cl_platform_id* platforms, cl_uint* num_platforms) {
    using Fn = cl_int (*)(cl_uint, cl_platform_id*, cl_uint*);
    auto fn = resolve_cl<Fn>("clGetPlatformIDs");
    return fn ? fn(num_entries, platforms, num_platforms) : CL_PLATFORM_NOT_FOUND_KHR;
}

cl_int clGetPlatformInfo(cl_platform_id platform, cl_platform_info param_name, size_t param_value_size, void* param_value, size_t* param_value_size_ret) {
    using Fn = cl_int (*)(cl_platform_id, cl_platform_info, size_t, void*, size_t*);
    auto fn = resolve_cl<Fn>("clGetPlatformInfo");
    return fn ? fn(platform, param_name, param_value_size, param_value, param_value_size_ret) : CL_INVALID_PLATFORM;
}

cl_int clGetDeviceIDs(cl_platform_id platform, cl_device_type device_type, cl_uint num_entries, cl_device_id* devices, cl_uint* num_devices) {
    using Fn = cl_int (*)(cl_platform_id, cl_device_type, cl_uint, cl_device_id*, cl_uint*);
    auto fn = resolve_cl<Fn>("clGetDeviceIDs");
    return fn ? fn(platform, device_type, num_entries, devices, num_devices) : CL_DEVICE_NOT_FOUND;
}

cl_int clGetDeviceInfo(cl_device_id device, cl_device_info param_name, size_t param_value_size, void* param_value, size_t* param_value_size_ret) {
    using Fn = cl_int (*)(cl_device_id, cl_device_info, size_t, void*, size_t*);
    auto fn = resolve_cl<Fn>("clGetDeviceInfo");
    return fn ? fn(device, param_name, param_value_size, param_value, param_value_size_ret) : CL_INVALID_DEVICE;
}

cl_context clCreateContext(const cl_context_properties* properties, cl_uint num_devices, const cl_device_id* devices, void (*pfn_notify)(const char*, const void*, size_t, void*), void* user_data, cl_int* errcode_ret) {
    using Fn = cl_context (*)(const cl_context_properties*, cl_uint, const cl_device_id*, void (*)(const char*, const void*, size_t, void*), void*, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateContext");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(properties, num_devices, devices, pfn_notify, user_data, errcode_ret);
}

cl_int clReleaseContext(cl_context context) {
    using Fn = cl_int (*)(cl_context);
    auto fn = resolve_cl<Fn>("clReleaseContext");
    return fn ? fn(context) : CL_INVALID_CONTEXT;
}

cl_command_queue clCreateCommandQueue(cl_context context, cl_device_id device, cl_command_queue_properties properties, cl_int* errcode_ret) {
    using Fn = cl_command_queue (*)(cl_context, cl_device_id, cl_command_queue_properties, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateCommandQueue");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(context, device, properties, errcode_ret);
}

cl_int clReleaseCommandQueue(cl_command_queue command_queue) {
    using Fn = cl_int (*)(cl_command_queue);
    auto fn = resolve_cl<Fn>("clReleaseCommandQueue");
    return fn ? fn(command_queue) : CL_INVALID_COMMAND_QUEUE;
}

cl_mem clCreateBuffer(cl_context context, cl_mem_flags flags, size_t size, void* host_ptr, cl_int* errcode_ret) {
    using Fn = cl_mem (*)(cl_context, cl_mem_flags, size_t, void*, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateBuffer");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(context, flags, size, host_ptr, errcode_ret);
}

cl_mem clCreateBufferWithProperties(cl_context context, const cl_mem_properties* properties, cl_mem_flags flags, size_t size, void* host_ptr, cl_int* errcode_ret) {
    using Fn = cl_mem (*)(cl_context, const cl_mem_properties*, cl_mem_flags, size_t, void*, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateBufferWithProperties");
    if (!fn) {
        if (properties == nullptr || properties[0] == 0) {
            return clCreateBuffer(context, flags, size, host_ptr, errcode_ret);
        }
        if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION;
        return nullptr;
    }
    return fn(context, properties, flags, size, host_ptr, errcode_ret);
}

cl_mem clCreateSubBuffer(cl_mem buffer, cl_mem_flags flags, cl_buffer_create_type buffer_create_type, const void* buffer_create_info, cl_int* errcode_ret) {
    using Fn = cl_mem (*)(cl_mem, cl_mem_flags, cl_buffer_create_type, const void*, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateSubBuffer");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(buffer, flags, buffer_create_type, buffer_create_info, errcode_ret);
}

cl_mem clCreateImage(cl_context context, cl_mem_flags flags, const cl_image_format* image_format, const cl_image_desc* image_desc, void* host_ptr, cl_int* errcode_ret) {
    using Fn = cl_mem (*)(cl_context, cl_mem_flags, const cl_image_format*, const cl_image_desc*, void*, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateImage");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(context, flags, image_format, image_desc, host_ptr, errcode_ret);
}

cl_int clReleaseMemObject(cl_mem memobj) {
    using Fn = cl_int (*)(cl_mem);
    auto fn = resolve_cl<Fn>("clReleaseMemObject");
    return fn ? fn(memobj) : CL_INVALID_MEM_OBJECT;
}

cl_program clCreateProgramWithSource(cl_context context, cl_uint count, const char** strings, const size_t* lengths, cl_int* errcode_ret) {
    using Fn = cl_program (*)(cl_context, cl_uint, const char**, const size_t*, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateProgramWithSource");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(context, count, strings, lengths, errcode_ret);
}

cl_program clCreateProgramWithBinary(cl_context context, cl_uint num_devices, const cl_device_id* device_list, const size_t* lengths, const unsigned char** binaries, cl_int* binary_status, cl_int* errcode_ret) {
    using Fn = cl_program (*)(cl_context, cl_uint, const cl_device_id*, const size_t*, const unsigned char**, cl_int*, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateProgramWithBinary");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(context, num_devices, device_list, lengths, binaries, binary_status, errcode_ret);
}

cl_int clReleaseProgram(cl_program program) {
    using Fn = cl_int (*)(cl_program);
    auto fn = resolve_cl<Fn>("clReleaseProgram");
    return fn ? fn(program) : CL_INVALID_PROGRAM;
}

cl_int clBuildProgram(cl_program program, cl_uint num_devices, const cl_device_id* device_list, const char* options, void (*pfn_notify)(cl_program, void*), void* user_data) {
    using Fn = cl_int (*)(cl_program, cl_uint, const cl_device_id*, const char*, void (*)(cl_program, void*), void*);
    auto fn = resolve_cl<Fn>("clBuildProgram");
    return fn ? fn(program, num_devices, device_list, options, pfn_notify, user_data) : CL_INVALID_PROGRAM;
}

cl_int clGetProgramInfo(cl_program program, cl_program_info param_name, size_t param_value_size, void* param_value, size_t* param_value_size_ret) {
    using Fn = cl_int (*)(cl_program, cl_program_info, size_t, void*, size_t*);
    auto fn = resolve_cl<Fn>("clGetProgramInfo");
    return fn ? fn(program, param_name, param_value_size, param_value, param_value_size_ret) : CL_INVALID_PROGRAM;
}

cl_int clGetProgramBuildInfo(cl_program program, cl_device_id device, cl_program_build_info param_name, size_t param_value_size, void* param_value, size_t* param_value_size_ret) {
    using Fn = cl_int (*)(cl_program, cl_device_id, cl_program_build_info, size_t, void*, size_t*);
    auto fn = resolve_cl<Fn>("clGetProgramBuildInfo");
    return fn ? fn(program, device, param_name, param_value_size, param_value, param_value_size_ret) : CL_INVALID_PROGRAM;
}

cl_kernel clCreateKernel(cl_program program, const char* kernel_name, cl_int* errcode_ret) {
    using Fn = cl_kernel (*)(cl_program, const char*, cl_int*);
    auto fn = resolve_cl<Fn>("clCreateKernel");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(program, kernel_name, errcode_ret);
}

cl_int clReleaseKernel(cl_kernel kernel) {
    using Fn = cl_int (*)(cl_kernel);
    auto fn = resolve_cl<Fn>("clReleaseKernel");
    return fn ? fn(kernel) : CL_INVALID_KERNEL;
}

cl_int clSetKernelArg(cl_kernel kernel, cl_uint arg_index, size_t arg_size, const void* arg_value) {
    using Fn = cl_int (*)(cl_kernel, cl_uint, size_t, const void*);
    auto fn = resolve_cl<Fn>("clSetKernelArg");
    return fn ? fn(kernel, arg_index, arg_size, arg_value) : CL_INVALID_KERNEL;
}

cl_int clGetKernelInfo(cl_kernel kernel, cl_kernel_info param_name, size_t param_value_size, void* param_value, size_t* param_value_size_ret) {
    using Fn = cl_int (*)(cl_kernel, cl_kernel_info, size_t, void*, size_t*);
    auto fn = resolve_cl<Fn>("clGetKernelInfo");
    return fn ? fn(kernel, param_name, param_value_size, param_value, param_value_size_ret) : CL_INVALID_KERNEL;
}

cl_int clGetKernelWorkGroupInfo(cl_kernel kernel, cl_device_id device, cl_kernel_work_group_info param_name, size_t param_value_size, void* param_value, size_t* param_value_size_ret) {
    using Fn = cl_int (*)(cl_kernel, cl_device_id, cl_kernel_work_group_info, size_t, void*, size_t*);
    auto fn = resolve_cl<Fn>("clGetKernelWorkGroupInfo");
    return fn ? fn(kernel, device, param_name, param_value_size, param_value, param_value_size_ret) : CL_INVALID_KERNEL;
}

cl_int clGetKernelSubGroupInfo(cl_kernel kernel, cl_device_id device, cl_kernel_sub_group_info param_name, size_t input_value_size, const void* input_value, size_t param_value_size, void* param_value, size_t* param_value_size_ret) {
    using Fn = cl_int (*)(cl_kernel, cl_device_id, cl_kernel_sub_group_info, size_t, const void*, size_t, void*, size_t*);
    auto fn = resolve_cl<Fn>("clGetKernelSubGroupInfo");
    return fn ? fn(kernel, device, param_name, input_value_size, input_value, param_value_size, param_value, param_value_size_ret) : CL_INVALID_OPERATION;
}

cl_int clWaitForEvents(cl_uint num_events, const cl_event* event_list) {
    using Fn = cl_int (*)(cl_uint, const cl_event*);
    auto fn = resolve_cl<Fn>("clWaitForEvents");
    return fn ? fn(num_events, event_list) : CL_INVALID_EVENT;
}

cl_int clReleaseEvent(cl_event event) {
    using Fn = cl_int (*)(cl_event);
    auto fn = resolve_cl<Fn>("clReleaseEvent");
    return fn ? fn(event) : CL_INVALID_EVENT;
}

cl_int clGetEventProfilingInfo(cl_event event, cl_profiling_info param_name, size_t param_value_size, void* param_value, size_t* param_value_size_ret) {
    using Fn = cl_int (*)(cl_event, cl_profiling_info, size_t, void*, size_t*);
    auto fn = resolve_cl<Fn>("clGetEventProfilingInfo");
    return fn ? fn(event, param_name, param_value_size, param_value, param_value_size_ret) : CL_INVALID_EVENT;
}

cl_int clFlush(cl_command_queue command_queue) {
    using Fn = cl_int (*)(cl_command_queue);
    auto fn = resolve_cl<Fn>("clFlush");
    return fn ? fn(command_queue) : CL_INVALID_COMMAND_QUEUE;
}

cl_int clFinish(cl_command_queue command_queue) {
    using Fn = cl_int (*)(cl_command_queue);
    auto fn = resolve_cl<Fn>("clFinish");
    return fn ? fn(command_queue) : CL_INVALID_COMMAND_QUEUE;
}

cl_int clEnqueueReadBuffer(cl_command_queue command_queue, cl_mem buffer, cl_bool blocking_read, size_t offset, size_t size, void* ptr, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event) {
    using Fn = cl_int (*)(cl_command_queue, cl_mem, cl_bool, size_t, size_t, void*, cl_uint, const cl_event*, cl_event*);
    auto fn = resolve_cl<Fn>("clEnqueueReadBuffer");
    return fn ? fn(command_queue, buffer, blocking_read, offset, size, ptr, num_events_in_wait_list, event_wait_list, event) : CL_INVALID_COMMAND_QUEUE;
}

cl_int clEnqueueWriteBuffer(cl_command_queue command_queue, cl_mem buffer, cl_bool blocking_write, size_t offset, size_t size, const void* ptr, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event) {
    using Fn = cl_int (*)(cl_command_queue, cl_mem, cl_bool, size_t, size_t, const void*, cl_uint, const cl_event*, cl_event*);
    auto fn = resolve_cl<Fn>("clEnqueueWriteBuffer");
    return fn ? fn(command_queue, buffer, blocking_write, offset, size, ptr, num_events_in_wait_list, event_wait_list, event) : CL_INVALID_COMMAND_QUEUE;
}

cl_int clEnqueueFillBuffer(cl_command_queue command_queue, cl_mem buffer, const void* pattern, size_t pattern_size, size_t offset, size_t size, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event) {
    using Fn = cl_int (*)(cl_command_queue, cl_mem, const void*, size_t, size_t, size_t, cl_uint, const cl_event*, cl_event*);
    auto fn = resolve_cl<Fn>("clEnqueueFillBuffer");
    return fn ? fn(command_queue, buffer, pattern, pattern_size, offset, size, num_events_in_wait_list, event_wait_list, event) : CL_INVALID_COMMAND_QUEUE;
}

cl_int clEnqueueCopyBuffer(cl_command_queue command_queue, cl_mem src_buffer, cl_mem dst_buffer, size_t src_offset, size_t dst_offset, size_t size, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event) {
    using Fn = cl_int (*)(cl_command_queue, cl_mem, cl_mem, size_t, size_t, size_t, cl_uint, const cl_event*, cl_event*);
    auto fn = resolve_cl<Fn>("clEnqueueCopyBuffer");
    return fn ? fn(command_queue, src_buffer, dst_buffer, src_offset, dst_offset, size, num_events_in_wait_list, event_wait_list, event) : CL_INVALID_COMMAND_QUEUE;
}

void* clEnqueueMapBuffer(cl_command_queue command_queue, cl_mem buffer, cl_bool blocking_map, cl_map_flags map_flags, size_t offset, size_t size, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event, cl_int* errcode_ret) {
    using Fn = void* (*)(cl_command_queue, cl_mem, cl_bool, cl_map_flags, size_t, size_t, cl_uint, const cl_event*, cl_event*, cl_int*);
    auto fn = resolve_cl<Fn>("clEnqueueMapBuffer");
    if (!fn) { if (errcode_ret) *errcode_ret = CL_INVALID_OPERATION; return nullptr; }
    return fn(command_queue, buffer, blocking_map, map_flags, offset, size, num_events_in_wait_list, event_wait_list, event, errcode_ret);
}

cl_int clEnqueueUnmapMemObject(cl_command_queue command_queue, cl_mem memobj, void* mapped_ptr, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event) {
    using Fn = cl_int (*)(cl_command_queue, cl_mem, void*, cl_uint, const cl_event*, cl_event*);
    auto fn = resolve_cl<Fn>("clEnqueueUnmapMemObject");
    return fn ? fn(command_queue, memobj, mapped_ptr, num_events_in_wait_list, event_wait_list, event) : CL_INVALID_COMMAND_QUEUE;
}

cl_int clEnqueueNDRangeKernel(cl_command_queue command_queue, cl_kernel kernel, cl_uint work_dim, const size_t* global_work_offset, const size_t* global_work_size, const size_t* local_work_size, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event) {
    using Fn = cl_int (*)(cl_command_queue, cl_kernel, cl_uint, const size_t*, const size_t*, const size_t*, cl_uint, const cl_event*, cl_event*);
    auto fn = resolve_cl<Fn>("clEnqueueNDRangeKernel");
    return fn ? fn(command_queue, kernel, work_dim, global_work_offset, global_work_size, local_work_size, num_events_in_wait_list, event_wait_list, event) : CL_INVALID_COMMAND_QUEUE;
}

cl_int clEnqueueMarkerWithWaitList(cl_command_queue command_queue, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event) {
    using Fn = cl_int (*)(cl_command_queue, cl_uint, const cl_event*, cl_event*);
    auto fn = resolve_cl<Fn>("clEnqueueMarkerWithWaitList");
    return fn ? fn(command_queue, num_events_in_wait_list, event_wait_list, event) : CL_INVALID_COMMAND_QUEUE;
}

cl_int clEnqueueBarrierWithWaitList(cl_command_queue command_queue, cl_uint num_events_in_wait_list, const cl_event* event_wait_list, cl_event* event) {
    using Fn = cl_int (*)(cl_command_queue, cl_uint, const cl_event*, cl_event*);
    auto fn = resolve_cl<Fn>("clEnqueueBarrierWithWaitList");
    return fn ? fn(command_queue, num_events_in_wait_list, event_wait_list, event) : CL_INVALID_COMMAND_QUEUE;
}

} // extern "C"
