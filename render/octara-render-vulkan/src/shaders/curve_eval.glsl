#ifndef OCTARA_CURVE_EVAL
#define OCTARA_CURVE_EVAL

layout(buffer_reference,std430,buffer_reference_align=16) readonly buffer Curves { CurveTable table; };
layout(buffer_reference,std430,buffer_reference_align=16) readonly buffer Bands { CurveBand item[]; };
layout(buffer_reference,std430,buffer_reference_align=16) readonly buffer Quadratics { QuadraticBezier item[]; };

// Solve the ray intersection with a half-open parameter interval so adjoining curves
// share each endpoint. Fractional contributions analytically filter along the ray.
vec2 ray_crossing(float t,vec2 origin,vec2 linear,vec2 quadratic,float inverse_width) {
    if (t < 0.0 || t >= 1.0) { return vec2(0); }
    float x=(origin.x + t*(linear.x+t*quadratic.x))*inverse_width;
    float orientation=sign(linear.y+2.0*quadratic.y*t);
    return vec2(orientation*clamp(x+0.5,0.0,1.0),max(0.0,1.0-2.0*abs(x)));
}

vec2 curve_ray(vec2 p,QuadraticBezier curve,float inverse_width,bool vertical) {
    vec2 a=v2(curve.start), b=v2(curve.control), c=v2(curve.end);
    if (vertical) { p=p.yx; a=a.yx; b=b.yx; c=c.yx; }
    vec2 origin=a-p, linear=2.0*(b-a), quadratic=a-2.0*b+c;
    if (abs(quadratic.y)<1.e-7) {
        return abs(linear.y)<1.e-7 ? vec2(0) : ray_crossing(-origin.y/linear.y,origin,linear,quadratic,inverse_width);
    }
    float determinant=linear.y*linear.y-4.0*quadratic.y*origin.y;
    if (determinant<=0.0) { return vec2(0); }
    float q=-0.5*(linear.y+(linear.y>=0.0?1.0:-1.0)*sqrt(determinant));
    vec2 first=ray_crossing(q/quadratic.y,origin,linear,quadratic,inverse_width);
    vec2 second=ray_crossing(origin.y/q,origin,linear,quadratic,inverse_width);
    return vec2(first.x+second.x,max(first.y,second.y));
}

vec2 band_coverage(CurveTable table,vec4 rect,uint first,uint count,vec2 p,float pixel,bool vertical) {
    uint axis=vertical ? 0u : 1u;
    uint ray=1u-axis;
    if (p[axis]<rect[axis] || p[axis]>rect[axis+2u]) { return vec2(0); }
    float ratio=(p[axis]-rect[axis])/max(rect[axis+2u]-rect[axis],1.e-9);
    uint index=first+(vertical?count:0u)+min(uint(ratio*float(count)),count-1u);
    CurveBand band=Bands(table.bands_ptr).item[index];
    Words indices=Words(table.indices_ptr);
    Quadratics curves=Quadratics(table.curves_ptr);
    float inverse_width=1.0/max(pixel,1.e-8);
    vec2 result=vec2(0);
    for(uint i=0u;i<band.index_count;++i) {
        QuadraticBezier curve=curves.item[indices.item[band.first_index+i]];
        if (max(max(curve.start[ray],curve.control[ray]),curve.end[ray])<p[ray]-pixel*0.5) { break; }
        vec2 value=curve_ray(p,curve,inverse_width,vertical);
        result=vec2(result.x+value.x,max(result.y,value.y));
    }
    return result;
}

float fill_coverage(float winding,bool even_odd) {
    return even_odd ? 1.0-abs(1.0-mod(abs(winding),2.0)) : clamp(abs(winding),0.0,1.0);
}
float curve_coverage(CurveTable table,vec4 rect,uint first,uint count,uint flags,vec2 p,vec2 pixel) {
    if (count==0u) { return 0.0; }
    vec2 x=band_coverage(table,rect,first,count,p,pixel.x,false);
    vec2 y=band_coverage(table,rect,first,count,p,pixel.y,true);
    bool even_odd=(flags&1u)!=0u;
    vec2 amounts=vec2(fill_coverage(x.x,even_odd),fill_coverage(y.x,even_odd));
    vec2 weights=vec2(x.y,y.y);
    return max(min(amounts.x,amounts.y),dot(amounts,weights)/max(weights.x+weights.y,1.e-6));
}

#endif
