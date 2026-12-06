device = gpuDevice;
n = 65536;
signal = gpuArray(single(cos(2*pi*17*(0:n-1)/n)));
spectrum = gather(abs(fft(signal)));
[peak,bin] = max(spectrum(1:n/2));
assert(bin-1 == 17);
report = struct('format','gpu-fft-v1','device',device.Name,'samples',n, ...
    'peak_bin',bin-1,'peak_magnitude',peak,'matlab_release',version('-release'));
report.completed = true;
file = fopen('result.json','w');
assert(file >= 0);
fwrite(file,unicode2native(jsonencode(report),'UTF-8'),'uint8');
assert(fclose(file)==0);
