device = gpuDevice;
n = 65536;
signal = gpuArray(single(cos(2*pi*17*(0:n-1)/n)));
spectrum = abs(fft(signal));
on_gpu = isa(spectrum,'gpuArray');
assert(on_gpu);
[peak,bin] = max(gather(spectrum(1:n/2+1)));
bin = bin-1;
assert(bin == 17 && abs(double(peak)-n/2) < 1);
report = struct('format','gpu-fft-v1','backend','MATLAB gpuArray FFT', ...
    'device',device.Name,'compute_capability',device.ComputeCapability, ...
    'gpu_resident',on_gpu,'samples',n,'peak_bin',bin,'peak_magnitude',peak, ...
    'matlab_release',version('-release'));
workbench_publish(report);
% Release the arrays while the MATLAB GPU context is still active.
clear signal spectrum;
