ambient = 25;
tau = 60;
seconds = 0:3;
% Solve the unit-amplitude Newton cooling model at the hardware sample times.
[t, ratio] = ode45(@(~,y) -y/tau, seconds, 1);
report = struct('format','thermal-prediction-v1','solver','MATLAB ode45', ...
    'ambient_c',ambient,'tau_seconds',tau,'seconds',t','ratios',ratio', ...
    'matlab_release',version('-release'));
assert(max(abs(ratio(:)-exp(-t(:)/tau))) < 1e-5);
report.completed = true;
file = fopen('result.json','w');
assert(file >= 0);
fwrite(file,unicode2native(jsonencode(report),'UTF-8'),'uint8');
assert(fclose(file)==0);
